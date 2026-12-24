//! Core-owned terminal metadata and submission settlement.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::{mpsc, Mutex, Weak};

use aleph_protocol::pty::{
    PtyListResponse, PtySessionInfo, PtySpawnResponse, PTY_EXIT_TOPIC, PTY_SCREEN_TOPIC,
};
use aleph_protocol::terminal_provider::{
    ProviderEvent, ProviderReply, ProviderRequest, TerminalSpawn,
};
use aleph_protocol::worktrees::WorktreeId;
use serde_json::{json, Value};
use tokio::sync::{oneshot, Semaphore};
use tokio_util::sync::CancellationToken;

use super::provider::{
    CleanupEvidence, GenerationWork, TerminalProviderError, TerminalProviderNotification,
    TerminalProviderRuntime, TerminalRequestTicket,
};
use super::{SessionOwner, TerminalResidual};
use crate::builtin_tools::process_journal::{self, Verdict};
use crate::capability::provider::{
    ProviderHandle, ProviderId, ProviderLifecycle, ProviderTransport,
};
use crate::capability::tool_adapters::TerminalCapabilitySource;
use crate::gateway::event_bus::{GatewayEventBus, TopicEvent};
use crate::projects::authz::WorktreeAction;
use crate::sync_primitives::Arc;

const RETAINED_EXITS: usize = 4096;
// Legacy journal rows have no worktree stamp. Never disclose a private
// tombstone through the legacy lookup, even after the exit cache ages out.
pub(crate) const PRIVATE_PTY_PREFIX: &str = "wt-";

pub(crate) fn worktree_authorized(
    actor: Option<&str>,
    id: Option<&WorktreeId>,
    action: WorktreeAction,
) -> bool {
    use crate::gateway::security::store::slot::{users_authority, UsersAuthority};
    use crate::projects::{authz, ProjectStore};
    let Some(id) = id else { return true };
    let Some(actor) = actor else { return false };
    let UsersAuthority::Durable(users) = users_authority() else {
        return false;
    };
    let Some(store) = ProjectStore::opened() else {
        return false;
    };
    authz::is_active_principal(users, actor)
        && crate::projects::worktrees::terminal_workspace(store, actor, id, action).is_ok()
}

struct Session {
    work: GenerationWork,
    owner: SessionOwner,
    info: Option<PtySessionInfo>,
    cwd: String,
    natural_exit: Option<NaturalExit>,
    viewport: Viewport,
    revoked: bool,
    spawn_pending: bool,
    cleanup: Option<(Verdict, &'static str)>,
}

#[derive(Default)]
struct Viewport {
    gate: Arc<tokio::sync::Mutex<()>>,
    committed: HashMap<String, (u16, u16)>,
    pending: HashMap<String, Weak<()>>,
    disconnect_dirty: bool,
    disconnect_running: bool,
}

impl Viewport {
    fn register(&mut self, connection: String) -> (String, Arc<()>) {
        self.pending.retain(|_, marker| marker.strong_count() > 0);
        let marker = self
            .pending
            .get(&connection)
            .and_then(Weak::upgrade)
            .unwrap_or_else(|| {
                let marker = Arc::new(());
                self.pending
                    .insert(connection.clone(), Arc::downgrade(&marker));
                marker
            });
        (connection, marker)
    }

    fn connected(&self, connection: &str, marker: &Arc<()>) -> bool {
        self.pending
            .get(connection)
            .is_some_and(|current| current.ptr_eq(&Arc::downgrade(marker)))
    }

    fn requested_size(&self, connection: Option<&str>, requested: (u16, u16)) -> (u16, u16) {
        let sizes = self
            .committed
            .iter()
            .filter_map(|(id, &size)| (Some(id.as_str()) != connection).then_some(size));
        match connection {
            Some(_) => size(sizes.chain([requested])).unwrap_or(requested),
            None => size(sizes).unwrap_or(requested),
        }
    }

    fn disconnect(&mut self, connection: &str) -> bool {
        let pending = self
            .pending
            .remove(connection)
            .is_some_and(|marker| marker.strong_count() > 0);
        if self.committed.remove(connection).is_none() && !pending {
            return false;
        }
        self.disconnect_dirty = true;
        !std::mem::replace(&mut self.disconnect_running, true)
    }
}

struct NaturalExit {
    code: Option<u32>,
    screen: String,
}

struct ExitNotice {
    code: Option<u32>,
    marker: Option<ExitMarkerWrite>,
}

struct ExitMarkerWrite {
    actor: String,
    tree: WorktreeId,
    exited: bool,
    previous: Option<mpsc::Receiver<()>>,
    done: mpsc::Sender<()>,
}

#[derive(Default)]
struct Sessions {
    active: HashMap<String, Session>,
    order: VecDeque<String>,
    evictions: HashSet<String>,
    exits: VecDeque<(String, u64, SessionOwner)>,
    marker_writes: HashMap<WorktreeId, mpsc::Receiver<()>>,
}

impl Sessions {
    // Reserve the write order at the same point as the session change. Neither
    // the preceding write nor SQLite may be waited on while holding sessions.
    fn marker_write(&mut self, owner: &SessionOwner, exited: bool) -> Option<ExitMarkerWrite> {
        let SessionOwner::Known {
            created_by: Some(actor),
            worktree_id: Some(tree),
        } = owner
        else {
            return None;
        };
        self.marker_writes
            .retain(|_, tail| matches!(tail.try_recv(), Err(mpsc::TryRecvError::Empty)));
        let (done, tail) = mpsc::channel();
        Some(ExitMarkerWrite {
            actor: actor.clone(),
            tree: tree.clone(),
            exited,
            previous: self.marker_writes.insert(tree.clone(), tail),
            done,
        })
    }

    fn viewport(&mut self, id: &str, generation: u64) -> Option<&mut Viewport> {
        let session = self.active.get_mut(id)?;
        (session.work.generation() == generation && session.info.is_some() && !session.revoked)
            .then_some(&mut session.viewport)
    }
}

// The victim occupies its slot until retirement. Its replacement owns that slot
// through directory revalidation, even if the caller drops the close future.
struct Eviction {
    manager: Arc<PtyManager>,
    id: String,
}

impl Drop for Eviction {
    fn drop(&mut self) {
        self.manager.sessions().evictions.remove(&self.id);
    }
}

pub struct PtyManager {
    source: Weak<TerminalCapabilitySource>,
    provider: ProviderHandle,
    runtime: TerminalProviderRuntime,
    bus: Arc<GatewayEventBus>,
    sessions: Mutex<Sessions>,
    resize_slots: Arc<Semaphore>,
}

impl PtyManager {
    pub(crate) fn new(
        source: Weak<TerminalCapabilitySource>,
        terminal: &crate::config::TerminalConfig,
        server: PathBuf,
        bus: Arc<GatewayEventBus>,
    ) -> Arc<Self> {
        let provider = ProviderHandle::new(ProviderLifecycle::new(
            ProviderId::new("gateway.pty").expect("static terminal provider id"),
            ProviderTransport::Bridge,
        ));
        Arc::new_cyclic(|weak: &Weak<Self>| {
            let weak = weak.clone();
            let runtime =
                TerminalProviderRuntime::new(provider.clone(), terminal, server, move |notice| {
                    if let Some(manager) = weak.upgrade() {
                        manager.receive(notice);
                    }
                });
            let runtime = runtime.expect("new provider can enter its configured lifecycle");
            Self {
                source,
                provider,
                runtime,
                bus,
                sessions: Mutex::new(Sessions::default()),
                resize_slots: Arc::new(Semaphore::new(aleph_terminal_provider_ipc::MAX_IN_FLIGHT)),
            }
        })
    }

    fn sessions(&self) -> std::sync::MutexGuard<'_, Sessions> {
        self.sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) fn provider_handle(&self) -> ProviderHandle {
        self.provider.clone()
    }

    pub(crate) fn snapshot(&self) -> super::provider::TerminalProviderSnapshot {
        self.runtime.snapshot()
    }

    pub(crate) fn update_idle_timeout(&self, seconds: u32) {
        self.runtime.update_idle_timeout(seconds);
    }

    pub(crate) fn config_pending(&self, terminal: &crate::config::TerminalConfig) -> bool {
        self.runtime.config_pending(terminal)
    }

    pub(crate) fn submit_config(
        &self,
        terminal: &crate::config::TerminalConfig,
        explicit_reload: bool,
    ) -> Result<super::provider::TerminalConfigReceipt, TerminalResidual> {
        self.runtime.submit_config(terminal, explicit_reload)
    }

    pub(crate) fn submit_disable(
        &self,
    ) -> Result<super::provider::TerminalConfigReceipt, TerminalResidual> {
        self.runtime.submit_disable()
    }

    pub(crate) fn occupied(&self) -> usize {
        self.sessions()
            .active
            .values()
            .filter(|session| !session.revoked)
            .count()
    }

    pub(crate) fn owned_generation(
        &self,
        id: &str,
        actor: Option<&str>,
        worktree_id: Option<&WorktreeId>,
    ) -> Option<u64> {
        let sessions = self.sessions();
        let session = sessions.active.get(id)?;
        if session.info.is_none()
            || session.revoked
            || !session.owner.matches_scope(actor, worktree_id)
        {
            return None;
        }
        let generation = session.work.generation();
        self.provider.acquire_call(generation).ok()?;
        Some(generation)
    }

    pub(crate) fn list(
        &self,
        actor: Option<&str>,
        worktree_id: Option<&WorktreeId>,
    ) -> PtyListResponse {
        let sessions = self.sessions();
        let rows: Vec<_> = sessions
            .order
            .iter()
            .filter_map(|id| {
                let session = sessions.active.get(id)?;
                if session.revoked || !session.owner.matches_scope(actor, worktree_id) {
                    return None;
                }
                self.provider.acquire_call(session.work.generation()).ok()?;
                session.info.clone()
            })
            .collect();
        let cached_exit = worktree_id.is_some()
            && rows.is_empty()
            && sessions
                .exits
                .iter()
                .rev()
                .any(|(_, _, owner)| owner.matches_scope(actor, worktree_id));
        drop(sessions);
        // The caller has already authorized this scope. A persisted marker never
        // supplies a session, a provider generation, or ownership of a frame.
        let exited = cached_exit
            || (rows.is_empty()
                && match (actor, worktree_id) {
                    (Some(actor), Some(tree)) => crate::projects::ProjectStore::opened()
                        .is_some_and(|store| {
                            store.terminal_exited(actor, tree).unwrap_or_else(|error| {
                                tracing::warn!(?error, "could not read worktree terminal exit");
                                false
                            })
                        }),
                    _ => false,
                });
        PtyListResponse {
            sessions: rows,
            exited,
            appearance: None,
        }
    }

    pub(crate) fn owner_of(&self, id: &str) -> SessionOwner {
        let sessions = self.sessions();
        if let Some(session) = sessions
            .active
            .get(id)
            .filter(|session| session.info.is_some())
        {
            return session.owner.clone();
        }
        sessions
            .exits
            .iter()
            .find(|(session_id, _, _)| session_id == id)
            .map_or(SessionOwner::Unknown, |(_, _, owner)| owner.clone())
    }

    pub(crate) fn frame_admits(&self, topic: &str, data: Option<&Value>) -> bool {
        if !matches!(topic, PTY_SCREEN_TOPIC | PTY_EXIT_TOPIC) {
            return true;
        }
        let Some((id, generation)) = data.and_then(|data| {
            Some((
                data.get("session_id")?.as_str()?,
                data.get("provider_generation")?.as_u64()?,
            ))
        }) else {
            return false;
        };
        let owner = {
            let sessions = self.sessions();
            if topic == PTY_EXIT_TOPIC {
                sessions
                    .exits
                    .iter()
                    .find(|(exited, stamp, _)| exited == id && *stamp == generation)
                    .map(|(_, _, owner)| owner.clone())
            } else {
                sessions
                    .active
                    .get(id)
                    .filter(|session| {
                        session.work.generation() == generation
                            && !session.revoked
                            && session.info.is_some()
                            && self.provider.acquire_call(generation).is_ok()
                    })
                    .map(|session| session.owner.clone())
            }
        };
        match owner {
            Some(SessionOwner::Known {
                created_by,
                worktree_id,
            }) => {
                let stamp = data
                    .and_then(|v| v.get("worktree_id"))
                    .and_then(Value::as_str);
                stamp == worktree_id.as_ref().map(|tree| tree.0.as_str())
                    && worktree_authorized(
                        created_by.as_deref(),
                        worktree_id.as_ref(),
                        WorktreeAction::Read,
                    )
            }
            _ => false,
        }
    }

    pub(crate) async fn spawn(
        self: &Arc<Self>,
        mut params: aleph_protocol::capability::PtySpawnParams,
        owner: Option<String>,
        config: crate::config::types::policies::TerminalConfig,
        cancel: CancellationToken,
        call: Arc<crate::capability::special::CapabilityHandlerCall>,
    ) -> Result<PtySpawnResponse, TerminalProviderError> {
        let work = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(TerminalProviderError::Cancelled),
            ready = self.runtime.ensure_spawn_ready() => ready?,
        };
        let generation = work.generation();
        let worktree_id = params.worktree_id.take();
        let mut id = uuid::Uuid::new_v4().to_string();
        if worktree_id.is_some() {
            id.insert_str(0, PRIVATE_PTY_PREFIX);
        }
        let mut directory = None;
        let mut eviction: Option<Arc<Eviction>> = None;
        loop {
            // Eviction awaits a provider reply. Resolve again on every pass so no
            // checkout path or grant can survive that wait without validation.
            if let Some(tree) = &worktree_id {
                let actor = owner
                    .as_deref()
                    .ok_or(TerminalProviderError::Unavailable(generation))?;
                let service = crate::projects::worktrees::WorktreeService::new(
                    crate::projects::ProjectStore::shared(),
                )
                .with_events(self.bus.clone());
                let selected = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return Err(TerminalProviderError::Cancelled),
                    result = service.task_directory(actor, tree) => result.map_err(|_| {
                        TerminalProviderError::Connection("worktree directory unavailable".into())
                    })?,
                };
                if directory
                    .as_ref()
                    .is_some_and(|previous| previous != &selected)
                {
                    return Err(TerminalProviderError::Connection(
                        "worktree directory changed".into(),
                    ));
                }
                params.cwd = Some(crate::utils::paths::display_string(&selected.cwd));
                directory = Some(selected);
                aleph_protocol::terminal_provider::validate_spawn_params(&params)
                    .map_err(|message| TerminalProviderError::Connection(message.into()))?;
            }
            if cancel.is_cancelled() {
                return Err(TerminalProviderError::Cancelled);
            }
            let oldest = {
                // Reserve capacity atomically, including launches still awaiting publication.
                let mut sessions = self.sessions();
                // Serialize the final admission check with lifecycle shutdown's census.
                if !worktree_authorized(
                    owner.as_deref(),
                    worktree_id.as_ref(),
                    WorktreeAction::Terminal,
                ) {
                    return Err(TerminalProviderError::Unavailable(generation));
                }
                if let Some(previous) = &eviction {
                    sessions.evictions.remove(&previous.id);
                }
                let reserved = sessions
                    .evictions
                    .iter()
                    .filter(|id| !sessions.active.contains_key(*id))
                    .count();
                if sessions.active.len() + reserved < config.max_sessions.max(1) {
                    sessions.active.insert(
                        id.clone(),
                        Session {
                            work: work.clone(),
                            owner: SessionOwner::Known {
                                created_by: owner.clone(),
                                worktree_id,
                            },
                            info: None,
                            cwd: params.cwd.clone().unwrap_or_default(),
                            natural_exit: None,
                            viewport: Viewport::default(),
                            revoked: false,
                            spawn_pending: true,
                            cleanup: None,
                        },
                    );
                    break;
                }
                let id = sessions
                    .order
                    .iter()
                    .find(|id| {
                        !sessions.evictions.contains(*id)
                            && sessions.active.get(*id).is_some_and(|session| {
                                !session.revoked
                                    && session
                                        .owner
                                        .matches_scope(owner.as_deref(), worktree_id.as_ref())
                            })
                    })
                    .cloned()
                    .ok_or_else(|| {
                        TerminalProviderError::Connection(
                            "terminal session limit reached outside this scope".into(),
                        )
                    })?;
                sessions.evictions.insert(id.clone());
                Arc::new(Eviction {
                    manager: self.clone(),
                    id,
                })
            };
            self.close(
                generation,
                oldest.id.clone(),
                cancel.clone(),
                Some(oldest.clone()),
            )
            .await?;
            eviction = Some(oldest);
        }
        process_journal::record_pty_spawn(
            &id,
            params.command.as_deref().unwrap_or(""),
            params.cwd.as_deref().unwrap_or_default(),
            owner.as_deref(),
        );
        // The journal write can block. Check the canonical path once more at submission.
        if directory.is_some_and(|selected| !selected.available()) {
            let error = TerminalProviderError::Connection("worktree directory changed".into());
            self.abort_spawn(&id, &error);
            return Err(error);
        }
        let ticket = self.runtime.submit(
            generation,
            ProviderRequest::Spawn(TerminalSpawn {
                session_id: id.clone(),
                params,
                scrollback_lines: config.scrollback_lines,
            }),
            cancel.clone(),
        );
        let ticket = match ticket {
            Ok(ticket) => ticket,
            Err(error) => {
                self.abort_spawn(&id, &error);
                return Err(error);
            }
        };
        let manager = self.clone();
        let (complete, result) = oneshot::channel();
        let settlement_work = work.clone();
        tokio::spawn(async move {
            let _work = settlement_work;
            let outcome = ticket.wait().await;
            let settled = manager.settle_spawn(generation, id, outcome, call).await;
            let _ = complete.send(settled);
        });
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(TerminalProviderError::Cancelled),
            result = result => {
                let terminal = result.unwrap_or(Err(TerminalProviderError::Unavailable(generation)))?;
                self.provider.acquire_call(generation).map_err(|_| TerminalProviderError::Unavailable(generation))?;
                Ok(terminal)
            },
        }
    }

    fn abort_spawn(&self, id: &str, error: &TerminalProviderError) {
        if let Some(session) = self.sessions().active.remove(id) {
            if let Some(exit) = session.natural_exit {
                record_natural_exit(id, &exit);
                return;
            }
            let verdict = match error {
                TerminalProviderError::UnknownOutcome { .. }
                | TerminalProviderError::Rejected(
                    aleph_protocol::terminal_provider::ProviderFailure::CleanupFailure { .. },
                ) => Verdict::Unknown,
                _ => Verdict::Exited,
            };
            process_journal::record_pty_settled(id, verdict, None, &error.to_string());
        }
    }

    async fn settle_spawn(
        self: &Arc<Self>,
        generation: u64,
        id: String,
        outcome: Result<ProviderReply, TerminalProviderError>,
        call: Arc<crate::capability::special::CapabilityHandlerCall>,
    ) -> Result<PtySpawnResponse, TerminalProviderError> {
        let (terminal, pid) = match outcome {
            Ok(ProviderReply::Spawn { terminal, pid }) if terminal.session_id == id => {
                (terminal, pid)
            }
            Ok(_) => {
                return Err(TerminalProviderError::Connection(
                    "provider returned a mismatched terminal session".into(),
                ))
            }
            Err(error) => {
                self.abort_spawn(&id, &error);
                return Err(error);
            }
        };
        let unavailable = || TerminalProviderError::Unavailable(generation);
        let source = self.source.upgrade();
        let terminal_policy = match &source {
            Some(source) => Some(source.admission_config().await),
            None => None,
        };
        // Do not hold the session table while rechecking project grants.
        let owner = self
            .sessions()
            .active
            .get(&id)
            .ok_or_else(unavailable)?
            .owner
            .clone();
        let SessionOwner::Known {
            created_by,
            worktree_id,
        } = &owner
        else {
            return Err(unavailable());
        };
        let authorized = worktree_authorized(
            created_by.as_deref(),
            worktree_id.as_ref(),
            WorktreeAction::Read,
        );
        let (publication, notice, needs_close, marker) = {
            let mut sessions = self.sessions();
            let session = sessions.active.get_mut(&id).ok_or_else(unavailable)?;
            process_journal::record_pty_launch(&id, pid, &terminal.shell, &session.cwd);
            session.spawn_pending = false;
            let cleanup = session.cleanup.take();
            let publication = if let (Some(source), Some(policy)) = (&source, &terminal_policy) {
                if authorized
                    && policy.effective_terminal().enabled
                    && !session.revoked
                    && cleanup.is_none()
                {
                    source
                        .register_session_for_call(
                            &id,
                            created_by.as_deref(),
                            Some(call.context().clone()),
                        )
                        .map_err(|error| TerminalProviderError::Connection(error.to_string()))
                        .and_then(|()| {
                            let info = PtySessionInfo {
                                worktree_id: worktree_id.clone(),
                                session_id: id.clone(),
                                shell: terminal.shell.clone(),
                                cwd: session.cwd.clone(),
                                created_at: chrono::Utc::now().timestamp(),
                                closed: false,
                            };
                            source
                                .commit_session_checked(&id, || {
                                    self.provider
                                        .with_call_admission(generation, || {
                                            session.info = Some(info);
                                        })
                                        .map_err(|_| {
                                            crate::capability::facade::ResolveError::StaleProvider
                                        })
                                })
                                .map_err(TerminalProviderError::Connection)
                        })
                } else {
                    Err(unavailable())
                }
            } else {
                Err(unavailable())
            };
            let has_exit = session.natural_exit.is_some();
            if publication.is_ok() {
                sessions.order.push_back(id.clone());
            }
            // An exit received before the spawn reply queues only the exit marker.
            let marker = if publication.is_ok() && !has_exit {
                sessions.marker_write(&owner, false)
            } else {
                None
            };
            let notice = if has_exit || cleanup.is_some() {
                Self::retire_locked(&mut sessions, generation, &id, cleanup)
            } else {
                None
            };
            let needs_close = publication.is_err() && sessions.active.contains_key(&id);
            (publication, notice, needs_close, marker)
        };
        drop(terminal_policy);
        if let Some(marker) = marker {
            marker.persist(crate::projects::ProjectStore::opened());
        }
        match publication {
            Ok(receipt) => {
                receipt.flush();
                self.publish_exit(generation, &id, notice);
                Ok(terminal)
            }
            Err(error) => {
                if let Some(source) = source {
                    source.withdraw_session(&id);
                }
                if needs_close {
                    self.compensate_spawn(generation, &id).await;
                }
                Err(error)
            }
        }
    }

    async fn compensate_spawn(&self, generation: u64, id: &str) {
        if !self.sessions().active.contains_key(id) {
            return;
        }
        let result = match self
            .runtime
            .submit_cleanup(
                generation,
                ProviderRequest::Close {
                    session_id: id.to_owned(),
                },
            )
            .await
        {
            Ok(ticket) => self.settle_close(generation, id, ticket).await,
            Err(error) => Err(error),
        };
        if result.is_err() && self.sessions().active.contains_key(id) {
            self.runtime.reclaim_generation(generation);
        }
    }

    pub(crate) async fn stop_worktree(self: &Arc<Self>, actor: &str, tree: &WorktreeId) -> bool {
        let targets = {
            let sessions = self.sessions();
            let mut targets = Vec::new();
            for (id, session) in &sessions.active {
                if session.owner.matches_scope(Some(actor), Some(tree)) {
                    if session.spawn_pending {
                        return false;
                    }
                    targets.push((session.work.generation(), id.clone()));
                }
            }
            targets
        };
        for (generation, id) in targets {
            if self
                .close(generation, id, CancellationToken::new(), None)
                .await
                .is_err()
            {
                return false;
            }
        }
        !self
            .sessions()
            .active
            .values()
            .any(|s| s.owner.matches_scope(Some(actor), Some(tree)))
    }

    pub(crate) async fn invoke(
        self: &Arc<Self>,
        generation: u64,
        id: String,
        request: ProviderRequest,
        cancel: CancellationToken,
    ) -> Result<ProviderReply, TerminalProviderError> {
        if matches!(request, ProviderRequest::Close { .. }) {
            return self
                .close(generation, id, cancel, None)
                .await
                .map(|screen| ProviderReply::Close { screen });
        }
        self.runtime.invoke(generation, request, cancel).await
    }

    async fn close(
        self: &Arc<Self>,
        generation: u64,
        id: String,
        cancel: CancellationToken,
        eviction: Option<Arc<Eviction>>,
    ) -> Result<String, TerminalProviderError> {
        if cancel.is_cancelled() {
            return Err(TerminalProviderError::Cancelled);
        }
        let work = self.runtime.reserve_work(generation)?;
        let ticket = self.runtime.submit(
            generation,
            ProviderRequest::Close {
                session_id: id.clone(),
            },
            cancel.clone(),
        )?;
        let manager = self.clone();
        let (complete, result) = oneshot::channel();
        let settlement_work = work.clone();
        tokio::spawn(async move {
            let _work = settlement_work;
            let outcome = manager.settle_close(generation, &id, ticket).await;
            // A dropped caller must not make an in-flight victim eligible again.
            drop(eviction);
            let _ = complete.send(outcome);
        });
        let screen = result
            .await
            .unwrap_or(Err(TerminalProviderError::Unavailable(generation)))?;
        self.provider
            .acquire_call(generation)
            .map_err(|_| TerminalProviderError::Unavailable(generation))?;
        Ok(screen)
    }

    async fn settle_close(
        &self,
        generation: u64,
        id: &str,
        ticket: TerminalRequestTicket,
    ) -> Result<String, TerminalProviderError> {
        match ticket.wait().await? {
            ProviderReply::Close { screen } => {
                self.retire(generation, id, Some((Verdict::Killed, &screen)));
                Ok(screen)
            }
            _ => Err(TerminalProviderError::Connection(
                "provider returned a mismatched close reply".into(),
            )),
        }
    }

    pub(crate) async fn resize(
        self: &Arc<Self>,
        generation: u64,
        id: String,
        connection: Option<String>,
        requested: (u16, u16),
        cancel: CancellationToken,
    ) -> Result<ProviderReply, TerminalProviderError> {
        // The caller can still cancel queued work after handing off the ticket.
        // Once submitted, the task keeps the ordering gate through settlement.
        let cancel = cancel.child_token();
        let _cancel_on_drop = cancel.clone().drop_guard();
        let unavailable = || TerminalProviderError::Unavailable(generation);
        let work = self.runtime.reserve_work(generation)?;
        let slot = self
            .resize_slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| TerminalProviderError::Busy)?;
        let (gate, connection) = {
            let mut sessions = self.sessions();
            let viewport = sessions.viewport(&id, generation).ok_or_else(unavailable)?;
            (
                viewport.gate.clone(),
                connection.map(|connection| viewport.register(connection)),
            )
        };
        let ordered = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(TerminalProviderError::Cancelled),
            ordered = gate.lock_owned() => ordered,
        };
        if let SessionOwner::Known {
            created_by,
            worktree_id,
        } = self.owner_of(&id)
        {
            if !worktree_authorized(
                created_by.as_deref(),
                worktree_id.as_ref(),
                WorktreeAction::Terminal,
            ) {
                return Err(unavailable());
            }
        }
        let ticket = {
            let mut sessions = self.sessions();
            let viewport = sessions.viewport(&id, generation).ok_or_else(unavailable)?;
            if connection
                .as_ref()
                .is_some_and(|(id, marker)| !viewport.connected(id, marker))
            {
                return Err(TerminalProviderError::Cancelled);
            }
            let (rows, cols) =
                viewport.requested_size(connection.as_ref().map(|(id, _)| id.as_str()), requested);
            self.runtime.submit(
                generation,
                ProviderRequest::Resize {
                    session_id: id.clone(),
                    rows,
                    cols,
                },
                cancel,
            )?
        };
        let (complete, result) = oneshot::channel();
        let manager = self.clone();
        let settlement_work = work.clone();
        tokio::spawn(async move {
            let (_ordered, _slot, _work) = (ordered, slot, settlement_work);
            let outcome = ticket.wait().await;
            if let (Ok(ProviderReply::Resize), Some((connection, marker))) = (&outcome, connection)
            {
                let mut sessions = manager.sessions();
                if let Some(viewport) = sessions.viewport(&id, generation) {
                    if viewport.connected(&connection, &marker) {
                        viewport.committed.insert(connection, requested);
                    }
                }
            }
            let _ = complete.send(outcome);
        });
        let reply = result.await.map_err(|_| unavailable())??;
        self.provider
            .acquire_call(generation)
            .map_err(|_| unavailable())?;
        Ok(reply)
    }

    pub(crate) fn release_conn(self: &Arc<Self>, connection: &str) {
        let work = self
            .sessions()
            .active
            .iter_mut()
            .filter_map(|(id, session)| {
                (!session.revoked && session.viewport.disconnect(connection)).then(|| {
                    (
                        id.clone(),
                        session.work.generation(),
                        session.viewport.gate.clone(),
                        session.work.clone(),
                    )
                })
            })
            .collect::<Vec<_>>();
        for (id, generation, gate, work) in work {
            let manager = self.clone();
            tokio::spawn(async move {
                let _work = work;
                let _ordered = gate.lock_owned().await;
                manager.resize_after_disconnect(generation, &id).await;
            });
        }
    }

    async fn resize_after_disconnect(&self, generation: u64, id: &str) {
        loop {
            let (rows, cols) = {
                let mut sessions = self.sessions();
                let Some(viewport) = sessions.viewport(id, generation) else {
                    return;
                };
                if !std::mem::take(&mut viewport.disconnect_dirty) {
                    viewport.disconnect_running = false;
                    return;
                }
                let Some(dimensions) = size(viewport.committed.values().copied()) else {
                    viewport.disconnect_running = false;
                    return;
                };
                dimensions
            };
            let request = ProviderRequest::Resize {
                session_id: id.to_owned(),
                rows,
                cols,
            };
            let outcome = match self.runtime.submit_cleanup(generation, request).await {
                Ok(ticket) => ticket.wait().await,
                Err(error) => Err(error),
            };
            if let Err(error) = outcome {
                tracing::debug!(%error, generation, session_id = id, "terminal disconnect resize failed");
            }
        }
    }

    fn receive(&self, notice: TerminalProviderNotification) {
        match notice {
            TerminalProviderNotification::Event {
                generation,
                session_id,
                event,
            } => {
                if self.provider.acquire_call(generation).is_err() {
                    return;
                }
                match event {
                    ProviderEvent::Screen(frame) if frame.session_id == session_id => {
                        let mut data = match serde_json::to_value(frame) {
                            Ok(data) => data,
                            Err(_) => return,
                        };
                        data["provider_generation"] = generation.into();
                        self.publish_frame(PTY_SCREEN_TOPIC, &session_id, data);
                    }
                    ProviderEvent::Exit { exit_code, screen } => {
                        self.exit(generation, &session_id, exit_code, screen)
                    }
                    ProviderEvent::Screen(_) => {}
                }
            }
            TerminalProviderNotification::Revoked { generation } => {
                let live = {
                    let mut sessions = self.sessions();
                    sessions
                        .active
                        .iter_mut()
                        .filter_map(|(id, session)| {
                            if session.work.generation() != generation || session.revoked {
                                return None;
                            }
                            session.revoked = true;
                            session.info.as_ref().map(|_| id.clone())
                        })
                        .collect::<Vec<_>>()
                };
                for id in live {
                    self.retire(generation, &id, None);
                }
            }
            TerminalProviderNotification::Settled {
                generation,
                evidence,
            } => {
                let (verdict, detail) = match evidence {
                    CleanupEvidence::Stopped { .. } | CleanupEvidence::ReclaimedCrash { .. } => (
                        Verdict::Killed,
                        "terminal provider reclaimed the managed session",
                    ),
                    CleanupEvidence::Unconfirmed(_) => (
                        Verdict::Unknown,
                        "terminal provider could not verify managed session cleanup",
                    ),
                    CleanupEvidence::NoChild | CleanupEvidence::PreReadyExit { .. } => return,
                };
                let ids = self
                    .sessions()
                    .active
                    .iter_mut()
                    .filter_map(|(id, session)| {
                        if session.work.generation() != generation {
                            return None;
                        }
                        if session.spawn_pending {
                            session.cleanup = Some((verdict, detail));
                            return None;
                        }
                        Some(id.clone())
                    })
                    .collect::<Vec<_>>();
                for id in ids {
                    self.retire(generation, &id, Some((verdict, detail)));
                }
            }
        }
    }

    fn exit(&self, generation: u64, id: &str, code: Option<u32>, screen: String) {
        let notice = {
            let mut sessions = self.sessions();
            let Some(session) = sessions.active.get_mut(id) else {
                return;
            };
            if session.revoked
                || session.work.generation() != generation
                || session.natural_exit.is_some()
            {
                return;
            }
            session.natural_exit = Some(NaturalExit { code, screen });
            if session.spawn_pending {
                return;
            }
            Self::retire_locked(&mut sessions, generation, id, None)
        };
        self.publish_exit(generation, id, notice);
    }

    fn retire(&self, generation: u64, id: &str, fallback: Option<(Verdict, &str)>) {
        let notice = Self::retire_locked(&mut self.sessions(), generation, id, fallback);
        self.publish_exit(generation, id, notice);
    }

    fn retire_locked(
        sessions: &mut Sessions,
        generation: u64,
        id: &str,
        fallback: Option<(Verdict, &str)>,
    ) -> Option<ExitNotice> {
        let session = sessions
            .active
            .get_mut(id)
            .filter(|session| session.work.generation() == generation)?;
        let published = session.info.take().is_some();
        let owner = session.owner.clone();
        session.revoked = true;
        let natural = (!session.spawn_pending)
            .then(|| session.natural_exit.take())
            .flatten();
        let code = natural.as_ref().and_then(|exit| exit.code);
        let marker = if published && natural.is_some() {
            sessions.marker_write(&owner, true)
        } else {
            None
        };
        if let Some(exit) = natural {
            record_natural_exit(id, &exit);
            sessions.active.remove(id);
        } else if let Some((verdict, detail)) = fallback {
            process_journal::record_pty_settled(id, verdict, None, detail);
            sessions.active.remove(id);
        }
        if !published {
            return None;
        }
        sessions.order.retain(|active| active != id);
        if sessions.exits.len() >= RETAINED_EXITS {
            sessions.exits.pop_front();
        }
        sessions.exits.push_back((id.to_owned(), generation, owner));
        Some(ExitNotice { code, marker })
    }

    fn publish_exit(&self, generation: u64, id: &str, notice: Option<ExitNotice>) {
        let Some(ExitNotice { code, marker }) = notice else {
            return;
        };
        if let Some(marker) = marker {
            marker.persist(crate::projects::ProjectStore::opened());
        }
        if let Some(source) = self.source.upgrade() {
            source.withdraw_session_deferred(id).flush();
        }
        let data = json!({"session_id": id, "exit_code": code.unwrap_or(0), "provider_generation": generation});
        self.publish_frame(PTY_EXIT_TOPIC, id, data);
    }

    fn publish_frame(&self, topic: &'static str, id: &str, mut data: Value) {
        if let SessionOwner::Known {
            worktree_id: Some(tree),
            ..
        } = self.owner_of(id)
        {
            data["worktree_id"] = tree.0.into();
        }
        if self.frame_admits(topic, Some(&data)) {
            let _ = self.bus.publish_json(&TopicEvent::new(topic, data));
        }
    }
}

impl ExitMarkerWrite {
    fn persist(self, store: Option<&crate::projects::ProjectStore>) {
        if let Some(previous) = self.previous {
            let _ = previous.recv();
        }
        if let Some(store) = store {
            if let Err(error) = store.set_terminal_exited(&self.actor, &self.tree, self.exited) {
                tracing::warn!(?error, "could not persist worktree terminal exit");
            }
        }
        let _ = self.done.send(());
    }
}

fn record_natural_exit(id: &str, exit: &NaturalExit) {
    process_journal::record_pty_settled(
        id,
        Verdict::Exited,
        exit.code.map(|code| code as i32),
        &exit.screen,
    );
}

fn size(viewports: impl IntoIterator<Item = (u16, u16)>) -> Option<(u16, u16)> {
    viewports
        .into_iter()
        .reduce(|(rows, cols), (other_rows, other_cols)| {
            (rows.min(other_rows), cols.min(other_cols))
        })
}

#[cfg(test)]
mod tests;
