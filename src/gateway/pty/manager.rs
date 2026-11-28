//! Core-owned terminal metadata and submission settlement.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Mutex, Weak};

use aleph_protocol::pty::{PtySessionInfo, PtySpawnResponse, PTY_EXIT_TOPIC, PTY_SCREEN_TOPIC};
use aleph_protocol::terminal_provider::{
    ProviderEvent, ProviderReply, ProviderRequest, TerminalSpawn,
};
use serde_json::{json, Value};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use super::provider::{
    CleanupEvidence, TerminalProviderError, TerminalProviderNotification, TerminalProviderRuntime,
};
use super::{owner_admits, SessionOwner, TerminalResidual};
use crate::builtin_tools::process_journal::{self, Verdict};
use crate::capability::provider::{
    ProviderHandle, ProviderId, ProviderLifecycle, ProviderTransport,
};
use crate::capability::tool_adapters::TerminalCapabilitySource;
use crate::gateway::event_bus::{GatewayEventBus, TopicEvent};
use crate::sync_primitives::Arc;

const RETAINED_EXITS: usize = 4096;

struct Session {
    generation: u64,
    owner: Option<String>,
    info: Option<PtySessionInfo>,
    cwd: String,
    early_exit: Option<(Option<u32>, String)>,
    viewports: HashMap<String, (u16, u16)>,
    revoked: bool,
    spawn_pending: bool,
    cleanup: Option<Verdict>,
}

#[derive(Default)]
struct Sessions {
    active: HashMap<String, Session>,
    order: VecDeque<String>,
    exits: VecDeque<(String, u64, Option<String>)>,
}

pub struct PtyManager {
    source: Weak<TerminalCapabilitySource>,
    provider: ProviderHandle,
    runtime: TerminalProviderRuntime,
    bus: Arc<GatewayEventBus>,
    sessions: Mutex<Sessions>,
    spawn_gate: Arc<tokio::sync::Mutex<()>>,
}

impl PtyManager {
    pub(crate) fn new(
        source: Weak<TerminalCapabilitySource>,
        enabled: bool,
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
                TerminalProviderRuntime::new(provider.clone(), enabled, server, move |notice| {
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
                spawn_gate: Default::default(),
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

    pub(crate) fn enable(&self) -> Result<(), TerminalResidual> {
        self.runtime.enable().map_err(|error| TerminalResidual {
            generation: self.provider.generation(),
            detail: error.to_string(),
        })
    }

    pub(crate) async fn disable(&self) -> Result<(), TerminalResidual> {
        self.runtime.disable().await
    }

    pub(crate) fn occupied(&self) -> usize {
        self.sessions()
            .active
            .values()
            .filter(|session| !session.revoked)
            .count()
    }

    pub(crate) fn owned_generation(&self, id: &str, actor: Option<&str>) -> Option<u64> {
        let sessions = self.sessions();
        let session = sessions.active.get(id)?;
        if session.info.is_none()
            || session.revoked
            || !owner_admits(session.owner.as_deref(), actor)
        {
            return None;
        }
        self.provider.acquire_call(session.generation).ok()?;
        Some(session.generation)
    }

    pub(crate) fn list(&self, actor: Option<&str>) -> Vec<PtySessionInfo> {
        let sessions = self.sessions();
        sessions
            .order
            .iter()
            .filter_map(|id| {
                let session = sessions.active.get(id)?;
                if session.revoked || !owner_admits(session.owner.as_deref(), actor) {
                    return None;
                }
                self.provider.acquire_call(session.generation).ok()?;
                session.info.clone()
            })
            .collect()
    }

    pub(crate) fn owner_of(&self, id: &str) -> SessionOwner {
        let sessions = self.sessions();
        if let Some(session) = sessions
            .active
            .get(id)
            .filter(|session| session.info.is_some())
        {
            return SessionOwner::Known(session.owner.clone());
        }
        sessions
            .exits
            .iter()
            .find(|(session_id, _, _)| session_id == id)
            .map_or(SessionOwner::Unknown, |(_, _, owner)| {
                SessionOwner::Known(owner.clone())
            })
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
        let sessions = self.sessions();
        if topic == PTY_EXIT_TOPIC {
            return sessions
                .exits
                .iter()
                .any(|(exited, stamp, _)| exited == id && *stamp == generation);
        }
        sessions.active.get(id).is_some_and(|session| {
            session.generation == generation
                && !session.revoked
                && session.info.is_some()
                && self.provider.acquire_call(generation).is_ok()
        })
    }

    pub(crate) async fn spawn(
        self: &Arc<Self>,
        params: aleph_protocol::capability::PtySpawnParams,
        owner: Option<String>,
        config: crate::config::types::policies::TerminalConfig,
        cancel: CancellationToken,
        call: Arc<crate::capability::special::CapabilityHandlerCall>,
    ) -> Result<PtySpawnResponse, TerminalProviderError> {
        let generation = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(TerminalProviderError::Cancelled),
            ready = self.runtime.ensure_ready() => ready?,
        };
        let slot = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(TerminalProviderError::Cancelled),
            slot = self.spawn_gate.clone().lock_owned() => slot,
        };
        loop {
            let oldest = {
                let sessions = self.sessions();
                (sessions.order.len() >= config.max_sessions.max(1))
                    .then(|| sessions.order.front().cloned())
                    .flatten()
            };
            let Some(oldest) = oldest else { break };
            self.close(generation, oldest, cancel.clone()).await?;
        }
        if cancel.is_cancelled() {
            return Err(TerminalProviderError::Cancelled);
        }
        let id = uuid::Uuid::new_v4().to_string();
        let cwd = params.cwd.clone().unwrap_or_default();
        process_journal::record_pty_spawn(
            &id,
            params.command.as_deref().unwrap_or(""),
            &cwd,
            owner.as_deref(),
        );
        self.sessions().active.insert(
            id.clone(),
            Session {
                generation,
                owner,
                info: None,
                cwd,
                early_exit: None,
                viewports: HashMap::new(),
                revoked: false,
                spawn_pending: true,
                cleanup: None,
            },
        );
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
        tokio::spawn(async move {
            let _slot = slot;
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
        if self.sessions().active.remove(id).is_some() {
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
        let Some(source) = self.source.upgrade() else {
            let _ = self.close(generation, id, CancellationToken::new()).await;
            return Err(unavailable());
        };
        let publication = {
            let terminal_policy = source.terminal_config().await;
            let mut sessions = self.sessions();
            let session = sessions.active.get_mut(&id).ok_or_else(unavailable)?;
            process_journal::record_pty_launch(&id, pid, &terminal.shell, &session.cwd);
            session.spawn_pending = false;
            if let Some(verdict) = session.cleanup.take() {
                drop(sessions);
                self.retire(
                    generation,
                    &id,
                    Some((verdict, None, "terminal provider generation settled")),
                );
                return Err(unavailable());
            }
            let registration = if terminal_policy.enabled {
                source.register_session_for_call(
                    &id,
                    session.owner.as_deref(),
                    Some(call.context().clone()),
                )
            } else {
                Err(crate::gateway::handlers::pty::PtyCapabilityError::Unavailable)
            };
            match registration {
                Ok(()) => {
                    let info = PtySessionInfo {
                        session_id: id.clone(),
                        shell: terminal.shell.clone(),
                        cwd: session.cwd.clone(),
                        created_at: chrono::Utc::now().timestamp(),
                        closed: false,
                    };
                    let committed = source.commit_session_checked(&id, || {
                        self.provider
                            .with_call_admission(generation, || {
                                session.info = Some(info);
                            })
                            .map_err(|_| crate::capability::facade::ResolveError::StaleProvider)
                    });
                    match committed {
                        Ok(receipt) => {
                            let early_exit = session.early_exit.take();
                            sessions.order.push_back(id.clone());
                            Ok((receipt, early_exit))
                        }
                        Err(error) => Err(error),
                    }
                }
                Err(error) => Err(error.to_string()),
            }
        };
        match publication {
            Ok((receipt, early_exit)) => {
                receipt.flush();
                if let Some((code, screen)) = early_exit {
                    self.exit(generation, &id, code, screen);
                }
                Ok(terminal)
            }
            Err(error) => {
                source.withdraw_session(&id);
                let _ = self.close(generation, id, CancellationToken::new()).await;
                Err(TerminalProviderError::Connection(error))
            }
        }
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
                .close(generation, id, cancel)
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
    ) -> Result<String, TerminalProviderError> {
        let ticket = self.runtime.submit(
            generation,
            ProviderRequest::Close {
                session_id: id.clone(),
            },
            cancel.clone(),
        )?;
        let manager = self.clone();
        let (complete, result) = oneshot::channel();
        tokio::spawn(async move {
            let outcome = match ticket.wait().await {
                Ok(ProviderReply::Close { screen }) => {
                    manager.retire(generation, &id, Some((Verdict::Killed, None, &screen)));
                    Ok(screen)
                }
                Ok(_) => Err(TerminalProviderError::Connection(
                    "provider returned a mismatched close reply".into(),
                )),
                Err(error) => Err(error),
            };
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

    pub(crate) fn viewport(
        &self,
        id: &str,
        connection: Option<String>,
        rows: u16,
        cols: u16,
    ) -> (u16, u16) {
        let mut sessions = self.sessions();
        let Some(session) = sessions.active.get_mut(id) else {
            return (rows, cols);
        };
        if let Some(connection) = connection {
            session.viewports.insert(connection, (rows, cols));
        }
        size(&session.viewports).unwrap_or((rows, cols))
    }

    pub(crate) fn release_conn(self: &Arc<Self>, connection: &str) {
        let resize = {
            let mut sessions = self.sessions();
            sessions
                .active
                .iter_mut()
                .filter_map(|(id, session)| {
                    session.viewports.remove(connection)?;
                    let (rows, cols) = size(&session.viewports)?;
                    Some((
                        session.generation,
                        ProviderRequest::Resize {
                            session_id: id.clone(),
                            rows,
                            cols,
                        },
                    ))
                })
                .collect::<Vec<_>>()
        };
        let manager = self.clone();
        tokio::spawn(async move {
            for (generation, request) in resize {
                let _ = manager
                    .runtime
                    .invoke(generation, request, CancellationToken::new())
                    .await;
            }
        });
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
                        if self.frame_admits(PTY_SCREEN_TOPIC, Some(&data)) {
                            self.emit(PTY_SCREEN_TOPIC, data);
                        }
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
                            if session.generation != generation || session.revoked {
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
                        if session.generation != generation {
                            return None;
                        }
                        if session.spawn_pending {
                            session.cleanup = Some(verdict);
                            return None;
                        }
                        Some(id.clone())
                    })
                    .collect::<Vec<_>>();
                for id in ids {
                    self.retire(generation, &id, Some((verdict, None, detail)));
                }
            }
        }
    }

    fn exit(&self, generation: u64, id: &str, code: Option<u32>, screen: String) {
        {
            let mut sessions = self.sessions();
            let Some(session) = sessions.active.get_mut(id) else {
                return;
            };
            if session.revoked || session.generation != generation {
                return;
            }
            if session.info.is_none() {
                session.early_exit = Some((code, screen));
                return;
            }
        }
        self.retire(generation, id, Some((Verdict::Exited, code, &screen)));
    }

    fn retire(&self, generation: u64, id: &str, verdict: Option<(Verdict, Option<u32>, &str)>) {
        {
            let mut sessions = self.sessions();
            let Some(session) = sessions
                .active
                .get_mut(id)
                .filter(|session| session.generation == generation)
            else {
                return;
            };
            let published = session.info.take().is_some();
            let owner = session.owner.clone();
            session.revoked = true;
            if let Some((verdict, code, screen)) = verdict {
                sessions.active.remove(id);
                process_journal::record_pty_settled(
                    id,
                    verdict,
                    code.map(|code| code as i32),
                    screen,
                );
            }
            if !published {
                return;
            }
            sessions.order.retain(|active| active != id);
            if sessions.exits.len() >= RETAINED_EXITS {
                sessions.exits.pop_front();
            }
            sessions.exits.push_back((id.to_owned(), generation, owner));
        }
        let code = verdict.and_then(|(_, code, _)| code);
        let receipt = self
            .source
            .upgrade()
            .map(|source| source.withdraw_session_deferred(id));
        if let Some(receipt) = receipt {
            receipt.flush();
        }
        self.emit(PTY_EXIT_TOPIC, json!({"session_id": id, "exit_code": code.unwrap_or(0), "provider_generation": generation}));
    }

    fn emit(&self, topic: &str, data: Value) {
        let _ = self.bus.publish_json(&TopicEvent::new(topic, data));
    }
}

fn size(viewports: &HashMap<String, (u16, u16)>) -> Option<(u16, u16)> {
    viewports
        .values()
        .copied()
        .reduce(|(rows, cols), (other_rows, other_cols)| {
            (rows.min(other_rows), cols.min(other_cols))
        })
}
