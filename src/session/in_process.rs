//! `InProcessActorSessionService` — the default `SessionService` implementation.
//!
//! Owns a router map from `SessionId` to the mpsc inbox of that session's
//! actor. `attach`/`wake` manage actor lifecycle; `emit_event`/`get_events`/
//! `subscribe` route commands to the right actor; `detach` shuts an actor
//! down. Events survive actor restarts because they live in `SQLite`.

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use tokio::sync::{broadcast, mpsc, oneshot, Mutex, RwLock};
use tokio::time::{timeout, Duration};

use crate::session::actor::{ActorCommand, SessionActor, DEFAULT_IDLE_TIMEOUT};
use crate::session::events::{now_ms, EventSeq, Retire, SessionEvent, SessionEventRecord, TurnId};
use crate::session::service::{SessionError, SessionHandle, SessionId, SessionService};
use crate::session::store::{BatchEffect, SessionEventStore};

const COMMAND_BUFFER: usize = 64;
const BROADCAST_BUFFER: usize = 256;
const SHUTDOWN_GRACE: Duration = Duration::from_secs(5);

// `derive(Clone)` applies cleanly: every field is `Arc<_>`, `Option<Arc<_>>`,
// or `Copy` (`Duration`); the macro generates the same `Arc::clone` calls.
#[derive(Clone)]
pub struct InProcessActorSessionService {
    store: Arc<dyn SessionEventStore>,
    // All three maps are wrapped in `Arc` so the service can be cheaply
    // cloned (Fix #3): the cleanup task spawned inside `spawn_actor` needs
    // a `'static + Send` handle to prune the maps after an actor exits,
    // and tests in Fix #2 share the service across concurrent tasks.
    senders: Arc<RwLock<HashMap<SessionId, mpsc::Sender<ActorCommand>>>>,
    broadcasters: Arc<RwLock<HashMap<SessionId, broadcast::Sender<SessionEventRecord>>>>,
    /// Per-session mutex serialising the entire `wake()` critical section.
    ///
    /// Without this, two concurrent `wake()` calls for the same session
    /// would race the "shutdown old / spawn new / emit SessionWoken"
    /// sequence: each removes the old sender, each spawns a fresh actor,
    /// and both `SessionWoken` markers land in the event log. Holding the
    /// per-key mutex for the duration of `wake()` makes the second caller
    /// wait, then re-read the now-current prior_head and skip the marker
    /// emit (it sees the freshly-spawned sender via the fast path).
    wake_locks: Arc<Mutex<HashMap<SessionId, Arc<Mutex<()>>>>>,
    idle_timeout: Duration,
    archive: Arc<std::sync::OnceLock<Arc<crate::workflow::archive::WorkflowArchive>>>,
    observer: Option<Arc<dyn crate::session::observer::SessionEventObserver>>,
    raw_memory_writer: Option<Arc<dyn crate::memory::store::raw_memory::RawMemoryStore>>,
}

impl InProcessActorSessionService {
    async fn emit_batch_with_effect(
        &self,
        id: &SessionId,
        events: Vec<SessionEvent>,
        effect: Option<BatchEffect>,
    ) -> Result<Vec<EventSeq>, SessionError> {
        let sender = self.writer_for(id).await?;
        let (tx, rx) = oneshot::channel();
        sender
            .send(ActorCommand::EmitBatch {
                events,
                effect,
                reply: tx,
            })
            .await
            .map_err(|e| {
                tracing::warn!(session_id = ?id, error = %e, "EmitBatch send failed");
                SessionError::ActorShutdown
            })?;
        rx.await.map_err(|e| {
            tracing::warn!(session_id = ?id, error = %e, "EmitBatch reply dropped");
            SessionError::AppendOutcomeUnknown(SessionError::ActorShutdown.to_string())
        })?
    }

    pub fn new(store: Arc<dyn SessionEventStore>) -> Self {
        Self {
            store,
            senders: Arc::new(RwLock::new(HashMap::new())),
            broadcasters: Arc::new(RwLock::new(HashMap::new())),
            wake_locks: Arc::new(Mutex::new(HashMap::new())),
            idle_timeout: DEFAULT_IDLE_TIMEOUT,
            archive: Arc::default(),
            observer: None,
            raw_memory_writer: None,
        }
    }

    /// Share the raw store with runtime producers without coupling it to SQLite indexes.
    pub fn with_raw_memory_writer(
        mut self,
        writer: Arc<dyn crate::memory::store::raw_memory::RawMemoryStore>,
    ) -> Self {
        self.raw_memory_writer = Some(writer);
        self
    }

    pub const fn with_idle_timeout(mut self, t: Duration) -> Self {
        self.idle_timeout = t;
        self
    }

    pub fn with_observer(
        mut self,
        obs: Arc<dyn crate::session::observer::SessionEventObserver>,
    ) -> Self {
        self.observer = Some(obs);
        self
    }

    async fn writer_for(&self, id: &SessionId) -> Result<mpsc::Sender<ActorCommand>, SessionError> {
        if let Some(sender) = self.sender_for(id).await {
            return Ok(sender);
        }
        let wake_lock = self.wake_lock_for(id).await;
        let _guard = wake_lock.lock().await;
        match self.sender_for(id).await {
            Some(sender) => Ok(sender),
            None => self.spawn_actor(id, None).await,
        }
    }

    async fn sender_for(&self, id: &SessionId) -> Option<mpsc::Sender<ActorCommand>> {
        self.senders
            .read()
            .await
            .get(id)
            .filter(|s| !s.is_closed())
            .cloned()
    }

    async fn wake_lock_for(&self, id: &SessionId) -> Arc<Mutex<()>> {
        let mut locks = self.wake_locks.lock().await;
        locks
            .entry(id.clone())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    async fn spawn_actor(
        &self,
        id: &SessionId,
        prior_head: Option<EventSeq>,
    ) -> Result<mpsc::Sender<ActorCommand>, SessionError> {
        // Phase 1: inspect the maps under write lock and decide whether to
        // (a) hand back an already-live sender, or (b) clear the way for a
        // fresh actor. For the wake path (`prior_head.is_some()`) we always
        // remove any existing sender: a concurrent `emit_event` may have
        // created a foreign actor between `wake()`'s sender-remove and its
        // `spawn_actor` call, and wake() must still emit SessionWoken as
        // the next append in the log. The foreign actor is shut down
        // below, outside the lock, before we install our replacement.
        let to_shutdown: Option<mpsc::Sender<ActorCommand>> = {
            let mut senders = self.senders.write().await;
            let mut broadcasters = self.broadcasters.write().await;

            if prior_head.is_some() {
                // Wake path: always create a fresh actor.
                let existing = senders.remove(id);
                broadcasters.remove(id);
                existing
            } else {
                // Normal path: double-check + stale sender cleanup.
                if let Some(sender) = senders.get(id) {
                    if !sender.is_closed() {
                        // mpsc::Sender is Arc-backed; clone is a refcount bump.
                        return Ok(sender.clone());
                    }
                    senders.remove(id);
                    broadcasters.remove(id);
                }
                None
            }
        };

        // Phase 2: shut down the previous actor (best-effort) outside the
        // maps lock so the awaited Shutdown reply does not block other
        // operations on unrelated sessions.
        if let Some(old_sender) = to_shutdown {
            let (stx, srx) = oneshot::channel();
            if old_sender
                .send(ActorCommand::Shutdown { reply: stx })
                .await
                .is_ok()
            {
                match timeout(SHUTDOWN_GRACE, srx).await {
                    Ok(Ok(())) => {}
                    Ok(Err(e)) => {
                        tracing::warn!(
                            session_id = ?id,
                            error = %e,
                            "spawn_actor Shutdown reply dropped"
                        );
                    }
                    Err(_) => {
                        tracing::warn!(
                            session_id = ?id,
                            "spawn_actor Shutdown timed out — old actor may \
                             still be running; replacing anyway"
                        );
                    }
                }
            }
        }

        // Phase 3: open the new inbox + broadcaster, and — only when
        // `wake()` is the caller — append `SessionWoken` at
        // `prior_head + 1` directly to the store, fire the observer, and
        // fan out on the broadcaster. Doing it here (instead of from
        // `wake()` after spawning) removes the race window in which a
        // concurrent `emit_event` could slip an event into the inbox of
        // the freshly-spawned actor ahead of the SessionWoken marker.
        let (tx, rx) = mpsc::channel(COMMAND_BUFFER);
        let (bcast_tx, _) = broadcast::channel(BROADCAST_BUFFER);

        if let Some(prior) = prior_head {
            let seq = prior + 1;
            let at = now_ms();
            let evt = SessionEvent::SessionWoken {
                at,
                prior_head: prior,
            };
            match self.store.append(id, seq, &evt, at).await {
                Ok(()) => {
                    let record = SessionEventRecord {
                        seq,
                        event: evt,
                        created_at_ms: at,
                    };
                    crate::session::actor::notify_appended(
                        id,
                        record,
                        self.observer.as_ref(),
                        &bcast_tx,
                    );
                }
                Err(e) => {
                    tracing::warn!(
                        session_id = ?id,
                        error = %e,
                        "SessionWoken append failed; falling through to fresh actor"
                    );
                }
            }
        }

        let mut observer = self.observer.clone();
        if let Some(archive) = self.archive.get().filter(|a| a.contains(id)) {
            let mut observers = observer.into_iter().collect::<Vec<_>>();
            observers.push(archive.clone());
            observer = Some(Arc::new(
                crate::session::composite_observer::CompositeObserver::new(observers),
            ));
        }
        let actor = SessionActor::new(
            // SessionKey is an enum (not Copy), so a clone is the same refcount
            // bump as before — kept the comment because rust-doctor was flagging
            // the explicit `.clone()` at the call site.
            id.clone(),
            Arc::clone(&self.store),
            rx,
            // broadcast::Sender is Arc-backed; clone is a refcount bump.
            bcast_tx.clone(),
            observer,
            self.idle_timeout,
        );

        // Phase 5 (set up first so the cleanup task is wired before the
        // actor can possibly exit): signal `done_tx` when the actor's
        // `run()` returns. The cleanup task then removes the entry iff
        // the entry's sender is `is_closed()` — i.e. iff the entry is
        // still our (now-dead) actor and has NOT been replaced by a
        // subsequent `wake()` or `spawn_actor`. Without the `is_closed`
        // guard, a wake() racing the old actor's exit would install a
        // fresh actor that the cleanup task then wrongly evicts.
        let (done_tx, done_rx) = oneshot::channel::<()>();
        tokio::spawn(async move {
            actor.run().await;
            let _ = done_tx.send(());
        });

        // Phase 4: install the new sender / broadcaster in the maps. The
        // map write is done under the maps lock so a concurrent
        // sender_for / wake / emit_event observes a consistent snapshot.
        {
            let mut senders = self.senders.write().await;
            let mut broadcasters = self.broadcasters.write().await;
            // SessionKey is an enum (not Copy) so the keys need a real clone.
            // The values are Arc-backed (mpsc/broadcast Sender) and cheap.
            senders.insert(id.clone(), tx.clone());
            broadcasters.insert(id.clone(), bcast_tx);
        }

        // Phase 5 (continued): spawn the map-prune task. Awaiting
        // `done_rx` here means the cleanup happens after the actor has
        // fully exited. The check-and-remove is performed under the
        // maps' write locks in a single critical section to avoid a
        // TOCTOU race where a concurrent `wake()` could replace the
        // closed sender with a fresh one between our `is_closed()` check
        // and our `remove()` call.
        let cleanup_svc = self.clone();
        let cleanup_id = id.clone();
        tokio::spawn(async move {
            let _ = done_rx.await;
            let mut senders = cleanup_svc.senders.write().await;
            let mut broadcasters = cleanup_svc.broadcasters.write().await;
            let should_remove = match senders.get(&cleanup_id) {
                None => false,
                Some(s) => s.is_closed(),
            };
            if should_remove {
                senders.remove(&cleanup_id);
                broadcasters.remove(&cleanup_id);
                cleanup_svc.wake_locks.lock().await.remove(&cleanup_id);
            }
        });

        Ok(tx)
    }
}

#[async_trait]
impl SessionService for InProcessActorSessionService {
    fn workflow_archive_slot(
        &self,
    ) -> Option<&std::sync::OnceLock<Arc<crate::workflow::archive::WorkflowArchive>>> {
        Some(&self.archive)
    }
    fn raw_memory_writer(
        &self,
    ) -> Option<Arc<dyn crate::memory::store::raw_memory::RawMemoryStore>> {
        self.raw_memory_writer.clone()
    }

    async fn attach(&self, id: SessionId) -> Result<SessionHandle, SessionError> {
        if self.sender_for(&id).await.is_none() {
            self.spawn_actor(&id, None).await?;
        }
        let head = self.store.load_head_seq(&id).await?;
        Ok(SessionHandle { id, head_seq: head })
    }

    async fn commit_folds(
        &self,
        proposal: crate::context::compact::commit::FoldProposal,
    ) -> Result<crate::context::compact::commit::FoldReceipt, SessionError> {
        let mut proposal = proposal;
        proposal.cancel = proposal.cancel.child_token();
        let write = proposal.prepare()?;
        let cancel = write.proposal.cancel.clone().drop_guard();
        let marker = SessionEvent::ViewFoldsCommitted {
            reference: write.reference.clone(),
        };
        self.emit_batch_with_effect(
            &write.proposal.access.id,
            vec![marker],
            Some(BatchEffect::CommitFolds(write.clone())),
        )
        .await?;
        cancel.disarm();
        write
            .outcome
            .get()
            .map(|outcome| outcome.receipt.clone())
            .ok_or_else(|| SessionError::AppendOutcomeUnknown("missing fold receipt".into()))
    }
    fn raw_store(&self, _: super::service::RawStoreAccess) -> Option<Arc<dyn SessionEventStore>> {
        Some(self.store.clone())
    }

    async fn raw_snapshot(&self, id: &SessionId) -> Result<super::RawSnapshot, SessionError> {
        let Some(sender) = self.sender_for(id).await else {
            return super::raw_view::load(self.store.as_ref(), id).await;
        };
        let (reply, rx) = oneshot::channel();
        sender
            .send(ActorCommand::RawSnapshot { reply })
            .await
            .map_err(|_| SessionError::ActorShutdown)?;
        rx.await.map_err(|_| SessionError::ActorShutdown)?
    }

    async fn get_events(
        &self,
        id: &SessionId,
        from: Option<EventSeq>,
        to: Option<EventSeq>,
    ) -> Result<Vec<SessionEventRecord>, SessionError> {
        let sender = match self.sender_for(id).await {
            Some(s) => s,
            None => {
                // Allow reads without a live actor — go direct to store.
                return self.store.load_events_range(id, from, to).await;
            }
        };
        let (tx, rx) = oneshot::channel();
        sender
            .send(ActorCommand::GetEvents {
                from,
                to,
                reply: tx,
            })
            .await
            .map_err(|e| {
                tracing::warn!(session_id = ?id, error = %e, "GetEvents send failed");
                SessionError::ActorShutdown
            })?;
        rx.await.map_err(|e| {
            tracing::warn!(session_id = ?id, error = %e, "GetEvents reply dropped");
            SessionError::ActorShutdown
        })?
    }

    async fn commit_tool_execution(
        &self,
        id: &SessionId,
        event: SessionEvent,
    ) -> Result<crate::session::ToolExecutionCommit, SessionError> {
        let sender = self.writer_for(id).await?;
        let (tx, rx) = oneshot::channel();
        sender
            .send(ActorCommand::CommitToolExecution { event, reply: tx })
            .await
            .map_err(|_| SessionError::ActorShutdown)?;
        // A dropped reply cannot establish which command owned a durable row.
        rx.await.map_err(|_| {
            SessionError::AppendOutcomeUnknown("tool execution actor reply dropped".into())
        })?
    }

    async fn repair_tool_calls(
        &self,
        id: &SessionId,
        turn_id: TurnId,
        call_ids: &[String],
    ) -> Result<usize, SessionError> {
        let sender = self.writer_for(id).await?;
        let (tx, rx) = oneshot::channel();
        sender
            .send(ActorCommand::RepairToolCalls {
                turn_id,
                call_ids: call_ids.to_vec(),
                reply: tx,
            })
            .await
            .map_err(|_| SessionError::ActorShutdown)?;
        rx.await.map_err(|_| {
            SessionError::AppendOutcomeUnknown("tool call repair reply dropped".into())
        })?
    }

    async fn emit_batch(
        &self,
        id: &SessionId,
        events: Vec<SessionEvent>,
        retire: Option<Retire>,
    ) -> Result<Vec<EventSeq>, SessionError> {
        self.emit_batch_with_effect(id, events, retire.map(BatchEffect::Retire))
            .await
    }

    async fn emit_split_close(
        &self,
        id: &SessionId,
        closer: SessionEvent,
    ) -> Result<Vec<EventSeq>, SessionError> {
        self.emit_batch_with_effect(id, vec![closer], Some(BatchEffect::SplitClose))
            .await
    }

    /// A batch of one through `emit_batch`, so the service has one write path.
    async fn emit_answer_stamp(
        &self,
        id: &SessionId,
        event: SessionEvent,
        stamp: super::service::AnswerStamp,
    ) -> Result<EventSeq, SessionError> {
        let effect = BatchEffect::answer(stamp);
        let seqs = self
            .emit_batch_with_effect(id, vec![event], Some(effect))
            .await?;
        seqs.first().copied().ok_or_else(|| {
            SessionError::AppendOutcomeUnknown("missing answer stamp sequence".into())
        })
    }

    async fn emit_event(
        &self,
        id: &SessionId,
        event: SessionEvent,
    ) -> Result<EventSeq, SessionError> {
        let seqs = self.emit_batch(id, vec![event], None).await?;
        seqs.first().copied().ok_or_else(|| {
            SessionError::AppendOutcomeUnknown("emit_batch: one event in, no seq out".into())
        })
    }

    async fn subscribe(
        &self,
        id: &SessionId,
    ) -> Result<broadcast::Receiver<SessionEventRecord>, SessionError> {
        // Fast path: verify sender is alive before handing out a broadcaster.
        // An idle-timed-out actor leaves its broadcaster in the map; without
        // this check subscribers would receive a dead channel.
        {
            let senders = self.senders.read().await;
            let broadcasters = self.broadcasters.read().await;
            if let (Some(sender), Some(bcast)) = (senders.get(id), broadcasters.get(id)) {
                if !sender.is_closed() {
                    return Ok(bcast.subscribe());
                }
            }
        }

        // Slow path: spawn (or re-spawn) the actor atomically.
        self.spawn_actor(id, None).await?;

        if self.sender_for(id).await.is_none() {
            return Err(SessionError::ActorShutdown);
        }

        let bcast = self
            .broadcasters
            .read()
            .await
            .get(id)
            .cloned()
            .ok_or_else(|| SessionError::Other("broadcaster missing after spawn".into()))?;
        Ok(bcast.subscribe())
    }

    async fn wake(&self, id: &SessionId) -> Result<SessionHandle, SessionError> {
        // Serialise concurrent wakes for the same session. The per-key
        // mutex covers the shutdown-old / capture-prior_head sequence so
        // two racing wake() callers cannot each spawn a fresh actor and
        // emit duplicate SessionWoken markers. The lock is RELEASED
        // before `spawn_actor` (which is fast — no 5 s wait), so a
        // second wake() does not block the full SHUTDOWN_GRACE.
        let wake_lock = self.wake_lock_for(id).await;
        let _guard = wake_lock.lock().await;

        // 1. Shutdown old actor if present.
        if let Some(sender) = self.senders.write().await.remove(id) {
            let (tx, rx) = oneshot::channel();
            if let Err(e) = sender.send(ActorCommand::Shutdown { reply: tx }).await {
                tracing::warn!(session_id = ?id, error = %e, "Wake shutdown send failed");
            }
            match timeout(SHUTDOWN_GRACE, rx).await {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    tracing::warn!(session_id = ?id, error = %e, "Wake shutdown reply dropped")
                }
                Err(_) => {
                    // The old actor may still be processing a command (the
                    // SQLite sequence counter is per-actor, so two live actors
                    // for the same session could clobber each other's inserts).
                    // Refuse to spawn a replacement and surface the timeout so
                    // the caller can decide whether to retry.
                    tracing::warn!(session_id = ?id, "Wake shutdown timed out after {:?}", SHUTDOWN_GRACE);
                    return Err(SessionError::ShutdownTimeout);
                }
            }
        }
        self.broadcasters.write().await.remove(id);

        // 2. Capture prior_head BEFORE spawning the new actor so the marker
        //    records the exact head the consumer observed pre-wake. We use
        //    `.ok()` so a transient store error degrades to "no marker"
        //    rather than failing wake(); the actor will simply come back
        //    with whatever head the store reports.
        let prior_head = self.store.load_head_seq(id).await.ok();

        // 3. Spawn fresh actor — spawn_actor appends SessionWoken at
        //    `prior_head + 1` atomically with the actor's first command,
        //    closing the race window where a concurrent `emit_event`
        //    could land between the shutdown and the marker. The
        //    `wake_lock` MUST be held across `spawn_actor`: previously
        //    the lock was dropped here, which let `emit_event` observe
        //    no sender in `self.senders`, fall through to
        //    `spawn_actor(id, None)`, and create a SECOND actor racing
        //    this one on `(session_id, seq)` — the documented
        //    `SessionWoken.seq == prior_head + 1` invariant could then
        //    be broken by the store's self-heal advancing SessionWoken
        //    to `prior_head + 2`. Holding the lock makes the whole
        //    sequence (shutdown → capture → spawn) atomic with respect
        //    to any concurrent wake/emit on the same session.
        self.spawn_actor(id, prior_head).await?;
        // `_guard` drops at end of scope. `spawn_actor` already appended
        // SessionWoken while holding the per-key wake lock, so the documented
        // atomicity window (shutdown → capture → spawn) has closed; the
        // remaining `new_head` arithmetic is local-only.

        // The new head the caller sees is `prior_head + 1` (SessionWoken
        // appended). If SessionWoken's append failed (store error), the
        // actor's own self-heal will resolve the next collision; the
        // returned handle is still a correct "upper bound on observed
        // state" for the caller.
        let new_head = prior_head.map(|p| p + 1).unwrap_or(1);

        Ok(SessionHandle {
            // SessionKey is an enum (not Copy) so the field needs a clone.
            id: id.clone(),
            head_seq: new_head,
        })
    }

    async fn detach(&self, id: &SessionId) -> Result<(), SessionError> {
        if let Some(sender) = self.senders.write().await.remove(id) {
            let (tx, rx) = oneshot::channel();
            if let Err(e) = sender.send(ActorCommand::Shutdown { reply: tx }).await {
                tracing::warn!(session_id = ?id, error = %e, "Detach shutdown send failed");
            }
            match timeout(SHUTDOWN_GRACE, rx).await {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    tracing::warn!(session_id = ?id, error = %e, "Detach shutdown reply dropped")
                }
                Err(_) => {
                    // Caller asked for the actor to stop; returning Ok here
                    // would let it perform direct store writes while the old
                    // actor may still be appending events. Surface the timeout.
                    tracing::warn!(session_id = ?id, "Detach shutdown timed out after {:?}", SHUTDOWN_GRACE);
                    return Err(SessionError::ShutdownTimeout);
                }
            }
        }
        self.broadcasters.write().await.remove(id);
        // Mirror `senders`/`broadcasters`: a detached session will not call
        // `wake()` again, so leaving its per-key mutex in the map is a slow
        // unbounded leak across many distinct ephemeral sessions (subagents,
        // compaction children). A future `wake()` simply re-creates the entry.
        self.wake_locks.lock().await.remove(id);
        Ok(())
    }
}

/// An isolated SQLite-backed session service for tests that exercise the journal.
#[cfg(test)]
pub(crate) fn new_test_session_service() -> Arc<InProcessActorSessionService> {
    use crate::session::store::{migrate_add_session_events, SqliteEventStore};

    let conn = rusqlite::Connection::open_in_memory().unwrap();
    migrate_add_session_events(&conn).unwrap();
    Arc::new(InProcessActorSessionService::new(Arc::new(
        SqliteEventStore::new(conn),
    )))
}

/// The process-wide `SessionService` used by tests whose code under test
/// reaches the service through the global slot (`global_session_service`) and
/// so cannot be handed one.
///
/// Wraps [`crate::session::store::install_test_event_store`]: one shared
/// service over that one shared in-memory store. `set_global_session_service`
/// only ever honours the first call, so every test must install the SAME
/// instance or the losers would silently write through a service the slot
/// never exposed. Tests keep to their own session keys.
#[cfg(test)]
pub(crate) fn install_test_session_service() -> Arc<InProcessActorSessionService> {
    static SVC: std::sync::OnceLock<Arc<InProcessActorSessionService>> = std::sync::OnceLock::new();
    let svc = SVC
        .get_or_init(|| {
            Arc::new(InProcessActorSessionService::new(
                crate::session::store::install_test_event_store(),
            ))
        })
        .clone();
    crate::session::service::set_global_session_service(svc.clone());
    svc
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capability::descriptor::CapabilityId;
    use crate::session::events::{ApprovalSource, MessageContent, RunOutcome, TurnTrigger};
    use crate::session::store::{migrate_add_session_events, SqliteEventStore};
    use crate::session::tool_execution::{
        ToolExecutionAttempt, ToolExecutionInputEvidence, ToolExecutionKey, ToolExecutionSettlement,
    };

    async fn test_store() -> Arc<dyn SessionEventStore> {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        migrate_add_session_events(&conn).unwrap();
        Arc::new(SqliteEventStore::new(conn))
    }

    async fn fresh_service() -> InProcessActorSessionService {
        InProcessActorSessionService::new(test_store().await)
    }

    fn sample_id(label: &str) -> SessionId {
        crate::routing::session_key::SessionKey::ephemeral(label)
    }

    fn turn_started(turn_id: uuid::Uuid) -> SessionEvent {
        SessionEvent::TurnStarted {
            turn_id,
            trigger: TurnTrigger::UserMessage,
            at: now_ms(),
        }
    }

    fn user_msg(turn_id: uuid::Uuid, text: &str) -> SessionEvent {
        SessionEvent::UserMessage {
            turn_id,
            content: MessageContent {
                text: text.to_string(),
                blocks: vec![],
                thinking: None,
                thinking_signature: None,
            },
            at: now_ms(),
            synthetic: false,
            author_user_id: None,
        }
    }

    fn run_started(run_id: &str) -> SessionEvent {
        SessionEvent::RunStarted {
            workspace_evidence: None,
            run_id: run_id.to_string(),
            at: now_ms(),
            project_root: None,
            envelope: None,
            telecom_provenance:
                crate::gateway::telecom::persisted_marker::PersistedTelecomMarker::Ordinary,
        }
    }

    fn run_finished(run_id: &str) -> SessionEvent {
        SessionEvent::RunFinished {
            run_id: run_id.to_string(),
            outcome: RunOutcome::Completed,
            at: now_ms(),
        }
    }

    /// Pin the atomic batch boundary on which the capability gate relies:
    /// an approval decision (`ToolCallApproved`) and its associated memo
    /// (`ApprovalMemo`) MUST land as a single contiguous commit, in that
    /// order, with no intervening seq from a separate `emit_event` call
    /// or actor pass. If a future refactor splits them into two top-level
    /// emits, this test fails by returning non-contiguous seqs, which the
    /// real replay path would then observe as a memo attached to a
    /// different call (or no call) than the decision that owns it.
    #[tokio::test]
    async fn approval_memo_batch_is_one_contiguous_commit() {
        let svc = fresh_service().await;
        let id = sample_id("approval-memo");
        let tid = uuid::Uuid::new_v4();
        let call_id = "call-001".to_string();
        let request_id = "req-001".to_string();

        let decision = SessionEvent::ToolCallApproved {
            turn_id: tid,
            call_id: call_id.clone(),
            by: ApprovalSource::User,
            at: now_ms(),
        };
        let memo = SessionEvent::ApprovalMemo {
            request_id: request_id.clone(),
            memo: "user typed: yes".to_string(),
            at: now_ms(),
        };

        let seqs = svc
            .emit_batch(&id, vec![decision, memo], None)
            .await
            .unwrap();

        // (1) Returned seqs are contiguous — exactly one slot apart. This
        // is the proof that the pair went through ONE `EmitBatch` arm of
        // the actor and NOT two back-to-back `emit_event` calls, which a
        // future regression could plausibly introduce as a "simplification".
        assert_eq!(seqs.len(), 2, "decision + memo must produce 2 seqs");
        assert_eq!(
            seqs[1].checked_sub(seqs[0]),
            Some(1),
            "decision and memo seqs must be contiguous (got {:?})",
            seqs
        );

        // (2) `get_events` returns both records in the SAME ORDER they
        // were submitted — the memo follows the decision in the durable
        // log. A reader that walks the log to assemble "(decision, memo)"
        // pairs relies on this invariant.
        let events = svc.get_events(&id, None, None).await.unwrap();
        assert_eq!(events.len(), 2);
        assert!(
            matches!(events[0].event, SessionEvent::ToolCallApproved { .. }),
            "first record must be the decision (got {:?})",
            events[0].event
        );
        assert!(
            matches!(events[1].event, SessionEvent::ApprovalMemo { .. }),
            "second record must be the memo (got {:?})",
            events[1].event
        );

        // (3) Carry the field signatures forward as fixtures so an
        // accidental enum-variant rename or field-type drift breaks HERE
        // instead of decoding silently elsewhere. The destructure also
        // re-checks the round-trip equality of what we wrote.
        if let SessionEvent::ToolCallApproved { call_id: c, by, .. } = &events[0].event {
            assert_eq!(c, &call_id);
            assert_eq!(*by, ApprovalSource::User);
        } else {
            panic!("decision destructure failed");
        }
        if let SessionEvent::ApprovalMemo {
            request_id: r,
            memo: m,
            ..
        } = &events[1].event
        {
            assert_eq!(r, &request_id);
            assert_eq!(m, "user typed: yes");
        } else {
            panic!("memo destructure failed");
        }
    }

    #[tokio::test]
    async fn a_batch_is_contiguous_observed_in_order_and_not_refired_on_replay() {
        struct Seen(std::sync::Mutex<Vec<EventSeq>>);
        impl crate::session::observer::SessionEventObserver for Seen {
            fn on_appended(&self, _id: &SessionId, rec: &SessionEventRecord) {
                self.0
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(rec.seq);
            }
        }
        let seen = Arc::new(Seen(std::sync::Mutex::new(vec![])));
        let store = test_store().await;
        let svc = InProcessActorSessionService::new(store).with_observer(seen.clone());
        let id = sample_id("batch");
        let t = uuid::Uuid::new_v4();
        let seqs = svc
            .emit_batch(
                &id,
                vec![turn_started(t), user_msg(t, "hi"), run_started("r")],
                None,
            )
            .await
            .unwrap();
        assert_eq!(seqs, vec![1, 2, 3]);
        assert_eq!(
            *seen.0.lock().unwrap_or_else(|e| e.into_inner()),
            vec![1, 2, 3]
        );
        svc.detach(&id).await.unwrap();
        // Re-attaching replays the log; the observer must NOT fire again.
        svc.attach(id.clone()).await.unwrap();
        assert_eq!(seen.0.lock().unwrap_or_else(|e| e.into_inner()).len(), 3);
        assert_eq!(svc.get_events(&id, None, None).await.unwrap().len(), 3);
    }

    #[tokio::test]
    async fn a_batch_with_retire_from_keeps_its_own_rows_live() {
        let svc = fresh_service().await;
        let id = sample_id("retire-batch");
        let t = uuid::Uuid::new_v4();
        for _ in 0..3 {
            svc.emit_event(&id, turn_started(t)).await.unwrap();
        }
        let seqs = svc
            .emit_batch(&id, vec![run_finished("r")], Some(Retire::From(2)))
            .await
            .unwrap();
        assert_eq!(seqs, vec![4]);
        let live: Vec<_> = svc
            .get_events(&id, None, None)
            .await
            .unwrap()
            .into_iter()
            .map(|r| r.seq)
            .collect();
        assert_eq!(live, vec![1, 4]);
    }

    /// A retire-only batch (no events) is legitimate: it appends nothing,
    /// replies with no seqs, shrinks the live log, and leaves seq allocation
    /// untouched — the next append still lands past the retired rows.
    #[tokio::test]
    async fn a_retire_only_batch_appends_nothing_and_shrinks_the_live_log() {
        let svc = fresh_service().await;
        let id = sample_id("retire-only");
        let t = uuid::Uuid::new_v4();
        for _ in 0..3 {
            svc.emit_event(&id, turn_started(t)).await.unwrap();
        }
        let seqs = svc
            .emit_batch(&id, vec![], Some(Retire::From(2)))
            .await
            .unwrap();
        assert_eq!(seqs, Vec::<EventSeq>::new());
        let live: Vec<_> = svc
            .get_events(&id, None, None)
            .await
            .unwrap()
            .into_iter()
            .map(|r| r.seq)
            .collect();
        assert_eq!(live, vec![1]);
        assert_eq!(
            svc.emit_event(&id, turn_started(t)).await.unwrap(),
            4,
            "retiring allocates nothing; the next append lands past the retired rows"
        );
    }

    /// The helper's whole contract is "the SAME instance every time, and that
    /// instance is what the global slot hands out" — a caller handed a fresh
    /// service would write through one the slot never exposed. `addr_eq`
    /// compares the data address behind the fat `dyn` pointer and the thin
    /// concrete one.
    #[test]
    fn install_test_session_service_is_one_instance_and_fills_the_slot() {
        let first = install_test_session_service();
        let second = install_test_session_service();
        assert!(Arc::ptr_eq(&first, &second));
        let global = crate::session::service::global_session_service()
            .expect("install must fill the global slot");
        assert!(std::ptr::addr_eq(Arc::as_ptr(&global), Arc::as_ptr(&first)));
    }

    /// The service face surfaces the actor's refusal as the caller's `Err`
    /// (not swallowed into `ActorShutdown`). That the refusal happens BEFORE
    /// the store is pinned one layer down, in
    /// `actor::tests::an_empty_batch_is_refused_before_the_store`, over a
    /// store that records whether it was reached — the real store here would
    /// refuse the same predicate with the same variant.
    #[tokio::test]
    async fn an_empty_batch_error_reaches_the_service_caller() {
        let svc = fresh_service().await;
        assert!(matches!(
            svc.emit_batch(&sample_id("empty"), vec![], None).await,
            Err(SessionError::Other(_))
        ));
    }

    #[tokio::test]
    async fn attach_is_idempotent() {
        let svc = fresh_service().await;
        let id = sample_id("idempo");
        let h1 = svc.attach(id.clone()).await.unwrap();
        let h2 = svc.attach(id.clone()).await.unwrap();
        assert_eq!(h1.id, h2.id);
        assert_eq!(h1.head_seq, h2.head_seq);
    }

    #[tokio::test]
    async fn emit_then_get_roundtrip() {
        let svc = fresh_service().await;
        let id = sample_id("rt");
        let tid = uuid::Uuid::new_v4();
        let seq = svc
            .emit_event(
                &id,
                SessionEvent::TurnStarted {
                    turn_id: tid,
                    trigger: TurnTrigger::UserMessage,
                    at: now_ms(),
                },
            )
            .await
            .unwrap();
        assert_eq!(seq, 1);
        let events = svc.get_events(&id, None, None).await.unwrap();
        assert_eq!(events.len(), 1);
    }

    /// Bug #4 regression: `chat.clear` used to wipe only the `messages`
    /// projection, so the model kept replaying the whole event log. Retiring the
    /// log must make the harness's real replay path — `get_events` → `build_prompt`
    /// — come back with zero prior turns, while a message sent afterwards still
    /// lands and is the only thing the model sees.
    #[tokio::test]
    async fn clearing_the_log_empties_the_harness_replay() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        migrate_add_session_events(&conn).unwrap();
        let store: Arc<dyn SessionEventStore> = Arc::new(SqliteEventStore::new(conn));
        let svc = InProcessActorSessionService::new(store.clone());
        let id = sample_id("clear");
        let tid = uuid::Uuid::new_v4();

        let user = |text: &str| SessionEvent::UserMessage {
            turn_id: tid,
            content: MessageContent {
                text: text.to_string(),
                blocks: vec![],
                thinking: None,
                thinking_signature: None,
            },
            at: now_ms(),
            synthetic: false,
            author_user_id: None,
        };

        svc.emit_event(&id, user("my bank pin is 1234"))
            .await
            .unwrap();
        svc.emit_event(
            &id,
            SessionEvent::AssistantMessage {
                turn_id: tid,
                content: MessageContent {
                    text: "noted".into(),
                    blocks: vec![],
                    thinking: None,
                    thinking_signature: None,
                },
                usage: None,
                at: now_ms(),
                model: None,
                model_provider: None,
                model_generation: None,
            },
        )
        .await
        .unwrap();

        let before = svc.get_events(&id, None, None).await.unwrap();
        let replayed = crate::harness::agent::prompt::build_prompt(&before, before.len());
        assert_eq!(replayed.len(), 2);

        store.retire_from(&id, 1).await.unwrap();

        let after = svc.get_events(&id, None, None).await.unwrap();
        assert!(after.is_empty(), "cleared events must not replay");
        assert!(
            crate::harness::agent::prompt::build_prompt(&after, after.len()).is_empty(),
            "the model must see no prior turns after a clear"
        );

        // The live actor keeps allocating past the retired seqs, and the new
        // message is the only thing left in the prompt.
        svc.emit_event(&id, user("what is my pin?")).await.unwrap();
        let resumed = svc.get_events(&id, None, None).await.unwrap();
        let prompt = crate::harness::agent::prompt::build_prompt(&resumed, resumed.len());
        assert_eq!(prompt.len(), 1);
        assert_eq!(resumed[0].seq, 3, "seq must advance past the retired rows");
    }

    #[tokio::test]
    async fn wake_writes_session_woken_with_prior_head() {
        let svc = fresh_service().await;
        let id = sample_id("wake");
        let tid = uuid::Uuid::new_v4();
        for _ in 0..3 {
            svc.emit_event(
                &id,
                SessionEvent::TurnStarted {
                    turn_id: tid,
                    trigger: TurnTrigger::UserMessage,
                    at: now_ms(),
                },
            )
            .await
            .unwrap();
        }
        let handle = svc.wake(&id).await.unwrap();
        assert_eq!(
            handle.head_seq, 4,
            "SessionWoken lands at seq 4 after 3 events"
        );

        let events = svc.get_events(&id, None, None).await.unwrap();
        let woken = events
            .iter()
            .find(|r| matches!(r.event, SessionEvent::SessionWoken { .. }));
        assert!(woken.is_some(), "expected SessionWoken marker in log");
        if let Some(r) = woken {
            if let SessionEvent::SessionWoken { prior_head, .. } = &r.event {
                assert_eq!(*prior_head, 3);
            } else {
                panic!("matched SessionWoken but destructure failed");
            }
        }
    }

    #[tokio::test]
    async fn answer_stamp_rechecks_after_sequence_collision_and_bills_once() {
        use crate::session::service::{AnswerAuthority, AnswerGuard, AnswerStamp};
        use std::sync::atomic::{AtomicUsize, Ordering};
        struct FirstAttempt(Arc<AtomicUsize>);
        impl AnswerGuard for FirstAttempt {}
        #[async_trait]
        impl AnswerAuthority for FirstAttempt {
            async fn try_enter(
                &self,
                _: &SessionId,
                _: &str,
            ) -> Option<tokio::sync::OwnedRwLockReadGuard<()>> {
                Arc::new(RwLock::new(())).try_read_owned().ok()
            }
            async fn try_guard(&self) -> Option<Box<dyn AnswerGuard + '_>> {
                if self.0.fetch_add(1, Ordering::SeqCst) == 0 {
                    Some(Box::new(FirstAttempt(self.0.clone())))
                } else {
                    None
                }
            }
        }
        let store = test_store().await;
        let svc = InProcessActorSessionService::new(store.clone());
        let id = sample_id("answer-retry");
        svc.emit_event(&id, turn_started(uuid::Uuid::new_v4()))
            .await
            .unwrap();
        let mut rx = svc.subscribe(&id).await.unwrap();
        // Advance storage behind the actor so only the first attempt collides.
        store
            .append(&id, 2, &turn_started(uuid::Uuid::new_v4()), 1)
            .await
            .unwrap();
        let attempts = Arc::new(AtomicUsize::new(0));
        let stamp = AnswerStamp {
            value: serde_json::json!({"answer":"stale"}),
            authority: Box::new(FirstAttempt(attempts.clone())),
        };
        let meta: SessionEvent = serde_json::from_value(serde_json::json!({
            "type":"assistant_run_meta", "turn_id":uuid::Uuid::new_v4(), "run_id":"r", "cost_usd":0.25, "at":2
        })).unwrap();
        assert_eq!(
            svc.emit_answer_stamp(&id, meta.clone(), stamp)
                .await
                .unwrap(),
            3
        );
        assert_eq!(attempts.load(Ordering::SeqCst), 2);
        let rows = svc.get_events(&id, None, None).await.unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(serde_json::json!(rows[2].event), serde_json::json!(meta));
        assert_eq!(
            serde_json::json!(rx.try_recv().unwrap().event),
            serde_json::json!(meta)
        );
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn subscribe_delivers_post_subscribe_events() {
        let svc = fresh_service().await;
        let id = sample_id("sub");
        svc.attach(id.clone()).await.unwrap();
        let mut rx = svc.subscribe(&id).await.unwrap();

        svc.emit_event(
            &id,
            SessionEvent::UserMessage {
                turn_id: uuid::Uuid::new_v4(),
                content: MessageContent {
                    text: "hi".into(),
                    blocks: vec![],
                    thinking: None,
                    thinking_signature: None,
                },
                at: now_ms(),
                synthetic: false,
                author_user_id: None,
            },
        )
        .await
        .unwrap();

        let record = tokio::time::timeout(Duration::from_secs(1), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(record.event, SessionEvent::UserMessage { .. }));
    }

    #[tokio::test]
    async fn observer_fires_on_new_append_not_on_replay() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        struct Counter(Arc<AtomicUsize>);
        impl crate::session::observer::SessionEventObserver for Counter {
            fn on_appended(&self, _id: &SessionId, _rec: &SessionEventRecord) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        migrate_add_session_events(&conn).unwrap();
        let store: Arc<dyn SessionEventStore> = Arc::new(SqliteEventStore::new(conn));
        let count = Arc::new(AtomicUsize::new(0));
        let svc = InProcessActorSessionService::new(store)
            .with_observer(Arc::new(Counter(count.clone())));
        let id = sample_id("obs");
        svc.emit_event(
            &id,
            SessionEvent::TurnStarted {
                turn_id: uuid::Uuid::new_v4(),
                trigger: TurnTrigger::UserMessage,
                at: now_ms(),
            },
        )
        .await
        .unwrap();
        assert_eq!(
            count.load(Ordering::SeqCst),
            1,
            "one new append => one callback"
        );
        // wake() forces actor restart; replay must NOT re-fire observer;
        // only the new SessionWoken append fires it once.
        svc.wake(&id).await.unwrap();
        assert_eq!(
            count.load(Ordering::SeqCst),
            2,
            "replay must NOT re-fire; only the new SessionWoken append does"
        );
    }

    #[tokio::test]
    async fn detach_stops_actor_but_keeps_events() {
        let svc = fresh_service().await;
        let id = sample_id("det");
        let tid = uuid::Uuid::new_v4();
        svc.emit_event(
            &id,
            SessionEvent::TurnStarted {
                turn_id: tid,
                trigger: TurnTrigger::UserMessage,
                at: now_ms(),
            },
        )
        .await
        .unwrap();
        svc.detach(&id).await.unwrap();

        // Events remain in the store.
        let events = svc.get_events(&id, None, None).await.unwrap();
        assert_eq!(events.len(), 1);

        // Re-attach works; head_seq reflects persisted events.
        let handle = svc.attach(id.clone()).await.unwrap();
        assert_eq!(handle.head_seq, 1);
    }

    /// Regression for the slow unbounded leak audit found in `wake_locks`:
    /// `detach()` removes the actor's sender/broadcaster, but every `wake()`
    /// that ever ran on a session also created a per-key `Arc<Mutex<()>>`
    /// here. A long-running daemon that wakes and detaches many distinct
    /// sessions would accumulate them forever. The fix is a single
    /// `wake_locks.remove(id)` at the end of `detach()`, mirroring the
    /// senders/broadcasters cleanup.
    ///
    /// Future `wake()` calls simply re-create the entry, so the leak fix has
    /// no behavioural effect on rewake of the same session.
    #[tokio::test]
    async fn detach_releases_the_wake_lock_entry() {
        let svc = fresh_service().await;
        let id = sample_id("wake-lock-leak");

        // First wake() allocates the per-key wake_lock.
        svc.wake(&id).await.unwrap();
        {
            let locks = svc.wake_locks.lock().await;
            assert!(
                locks.contains_key(&id),
                "wake() must populate the wake_lock map"
            );
        }

        svc.detach(&id).await.unwrap();
        {
            let locks = svc.wake_locks.lock().await;
            assert!(
                !locks.contains_key(&id),
                "detach() must release the wake_lock entry to avoid \
                 unbounded growth across many distinct sessions"
            );
        }
    }

    /// Fix #1 regression: when an actor exits via the idle-timeout path,
    /// the `finish_emitted` helper extracted from the hot arm must still
    /// fire the observer, broadcast, and reply — and persist the event
    /// — for events processed during the drain. With `idle_timeout = 0`
    /// the actor's first `select!` iteration either picks the inbox or
    /// immediately fires the idle timer; either way the seeded event
    /// must (a) increment the observer counter exactly once, and (b) be
    /// queryable through `get_events`.
    #[tokio::test]
    async fn idle_timeout_zero_observer_and_persistence() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        struct Counter(Arc<AtomicUsize>);
        impl crate::session::observer::SessionEventObserver for Counter {
            fn on_appended(&self, _id: &SessionId, _rec: &SessionEventRecord) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        migrate_add_session_events(&conn).unwrap();
        let store: Arc<dyn SessionEventStore> = Arc::new(SqliteEventStore::new(conn));
        let count = Arc::new(AtomicUsize::new(0));
        let svc = InProcessActorSessionService::new(store)
            .with_idle_timeout(Duration::from_millis(0))
            .with_observer(Arc::new(Counter(count.clone())));
        let id = sample_id("idle-zero");
        svc.emit_event(
            &id,
            SessionEvent::TurnStarted {
                turn_id: uuid::Uuid::new_v4(),
                trigger: TurnTrigger::UserMessage,
                at: now_ms(),
            },
        )
        .await
        .unwrap();
        // Allow the actor to idle-out (it has now processed the event).
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(
            count.load(Ordering::SeqCst),
            1,
            "observer must fire on every newly appended event, even with idle_timeout=0"
        );
        let events = svc.get_events(&id, None, None).await.unwrap();
        assert_eq!(events.len(), 1, "the event must be persisted");
    }

    /// Fix #2 regression: `wake()` and `emit_event` racing for the same
    /// session must never let a foreign event land before the
    /// `SessionWoken` marker for that wake. Pre-fix, the window between
    /// `wake()`'s shutdown and its own "spawn actor, then send the
    /// `SessionWoken` emit command" allowed a concurrent `emit_event` to
    /// insert itself into the freshly-spawned actor's inbox first. We assert
    /// the post-fix invariant: every `SessionWoken` in the log has
    /// `seq == prior_head + 1` and no foreign event interleaves between
    /// `prior_head` and the marker.
    #[tokio::test]
    async fn concurrent_wake_and_emit_keeps_session_woken_first() {
        let svc = fresh_service().await;
        let id = sample_id("race");
        let tid = uuid::Uuid::new_v4();
        for _ in 0..5 {
            svc.emit_event(
                &id,
                SessionEvent::TurnStarted {
                    turn_id: tid,
                    trigger: TurnTrigger::UserMessage,
                    at: now_ms(),
                },
            )
            .await
            .unwrap();
        }

        let k = 20;
        for _ in 0..k {
            let svc1 = svc.clone();
            let id1 = id.clone();
            let wake_handle = tokio::spawn(async move { svc1.wake(&id1).await });
            let svc2 = svc.clone();
            let id2 = id.clone();
            let emit_handle = tokio::spawn(async move {
                svc2.emit_event(
                    &id2,
                    SessionEvent::TurnStarted {
                        turn_id: uuid::Uuid::new_v4(),
                        trigger: TurnTrigger::UserMessage,
                        at: now_ms(),
                    },
                )
                .await
            });

            let _ = wake_handle.await.unwrap();
            let _ = emit_handle.await.unwrap();

            let events = svc.get_events(&id, None, None).await.unwrap();
            for ev in &events {
                if let SessionEvent::SessionWoken { prior_head, .. } = &ev.event {
                    let expected_seq = prior_head + 1;
                    assert_eq!(
                        ev.seq, expected_seq,
                        "SessionWoken seq must equal prior_head + 1"
                    );
                    // No foreign event should interleave between
                    // `prior_head` and `SessionWoken`'s seq.
                    for other in &events {
                        if other.seq > *prior_head && other.seq < ev.seq {
                            panic!(
                                "foreign event interleaved before SessionWoken: \
                                 {:?} at seq {} (prior_head={}, woken seq={})",
                                other.event, other.seq, prior_head, ev.seq
                            );
                        }
                    }
                }
            }
        }
    }

    /// Fix #3 regression: an actor that reaches the idle-timeout exit
    /// must have its `senders[id]` / `broadcasters[id]` entries pruned
    /// by the cleanup task spawned in `spawn_actor`. Without the
    /// cleanup, a long-running daemon that creates many distinct
    /// sessions (subagents, ephemeral keys) accumulates entries
    /// indefinitely — the same leak shape that was caught and fixed
    /// for `wake_locks` (see `detach_releases_the_wake_lock_entry`).
    #[tokio::test]
    async fn idle_timeout_prunes_senders_and_broadcasters() {
        let svc = fresh_service()
            .await
            .with_idle_timeout(Duration::from_millis(0));
        let id = sample_id("idle-prune");

        svc.emit_event(
            &id,
            SessionEvent::TurnStarted {
                turn_id: uuid::Uuid::new_v4(),
                trigger: TurnTrigger::UserMessage,
                at: now_ms(),
            },
        )
        .await
        .unwrap();

        // Verify the maps are populated immediately after emit.
        {
            let senders = svc.senders.read().await;
            let broadcasters = svc.broadcasters.read().await;
            assert!(senders.contains_key(&id));
            assert!(broadcasters.contains_key(&id));
        }

        // Wait for the actor to idle-out and the cleanup task to prune.
        tokio::time::sleep(Duration::from_millis(100)).await;

        let senders = svc.senders.read().await;
        let broadcasters = svc.broadcasters.read().await;
        assert!(
            !senders.contains_key(&id),
            "senders map must be pruned after actor exit"
        );
        assert!(
            !broadcasters.contains_key(&id),
            "broadcasters map must be pruned after actor exit"
        );
    }

    // -- In-process repair of an aborted turn's tool calls --------------------

    fn execution_key(turn_id: uuid::Uuid, call_id: &str) -> ToolExecutionKey {
        ToolExecutionKey {
            turn_id,
            call_id: call_id.to_owned(),
        }
    }

    /// Request a call under the protected boundary, as the harness does.
    async fn request_call(
        svc: &InProcessActorSessionService,
        id: &SessionId,
        turn_id: uuid::Uuid,
        call_id: &str,
    ) {
        svc.emit_batch(
            id,
            vec![
                SessionEvent::tool_call_requested(
                    turn_id,
                    call_id.to_owned(),
                    "bash".into(),
                    serde_json::json!({}),
                    None,
                ),
                SessionEvent::ToolExecutionTracked {
                    key: execution_key(turn_id, call_id),
                    parent: None,
                    operation_owner_user_id: None,
                    at: now_ms(),
                },
            ],
            None,
        )
        .await
        .unwrap();
    }

    /// Admit a requested call without a receipt: its outcome is unknown.
    async fn admit_call(
        svc: &InProcessActorSessionService,
        id: &SessionId,
        turn_id: uuid::Uuid,
        call_id: &str,
    ) -> uuid::Uuid {
        let attempt_id = uuid::Uuid::new_v4();
        svc.commit_tool_execution(
            id,
            SessionEvent::ToolExecutionAdmitted {
                key: execution_key(turn_id, call_id),
                attempt: ToolExecutionAttempt {
                    attempt_id,
                    target: CapabilityId {
                        namespace: crate::capability::backend::TOOL_NAMESPACE.into(),
                        name: "bash".into(),
                    },
                    input: ToolExecutionInputEvidence::Withheld,
                    owner_generation: None,
                    replay: None,
                },
                at: now_ms(),
            },
        )
        .await
        .unwrap();
        attempt_id
    }

    /// `(call_id, error, delivery_unavailable)` of every `ToolError` in the log.
    async fn tool_errors(
        svc: &InProcessActorSessionService,
        id: &SessionId,
    ) -> Vec<(String, String, bool)> {
        svc.get_events(id, None, None)
            .await
            .unwrap()
            .into_iter()
            .filter_map(|record| match record.event {
                SessionEvent::ToolError {
                    call_id,
                    error,
                    delivery_unavailable,
                    ..
                } => Some((call_id, error, delivery_unavailable)),
                _ => None,
            })
            .collect()
    }

    async fn running_turn(label: &str) -> (InProcessActorSessionService, SessionId, uuid::Uuid) {
        let svc = fresh_service().await;
        let id = sample_id(label);
        let turn_id = uuid::Uuid::new_v4();
        svc.emit_batch(
            &id,
            vec![
                run_started("r1"),
                turn_started(turn_id),
                user_msg(turn_id, "go"),
            ],
            None,
        )
        .await
        .unwrap();
        (svc, id, turn_id)
    }

    #[tokio::test]
    async fn repair_answers_only_the_named_calls() {
        let (svc, id, turn_id) = running_turn("repair-named").await;
        request_call(&svc, &id, turn_id, "a").await;
        request_call(&svc, &id, turn_id, "b").await;

        let other_turn = uuid::Uuid::new_v4();
        assert_eq!(
            svc.repair_tool_calls(&id, other_turn, &["a".to_string()])
                .await
                .unwrap(),
            0,
            "a call is named by its turn as well as its id"
        );
        assert_eq!(
            svc.repair_tool_calls(&id, turn_id, &["a".to_string()])
                .await
                .unwrap(),
            1
        );

        let snapshot = svc.store.load_recovery_events(&id).await.unwrap();
        let reduction = crate::session::reduction::reduce_recovery_run(&snapshot).unwrap();
        let dangling: Vec<&str> = reduction
            .dangling
            .iter()
            .map(|call| call.call_id.as_str())
            .collect();
        assert_eq!(dangling, vec!["b"]);
    }

    #[tokio::test]
    async fn repair_tells_unadmitted_from_unknown() {
        let (svc, id, turn_id) = running_turn("repair-text").await;
        request_call(&svc, &id, turn_id, "unadmitted").await;
        request_call(&svc, &id, turn_id, "unknown").await;
        admit_call(&svc, &id, turn_id, "unknown").await;

        let ids = ["unadmitted".to_string(), "unknown".to_string()];
        assert_eq!(svc.repair_tool_calls(&id, turn_id, &ids).await.unwrap(), 2);

        let errors = tool_errors(&svc, &id).await;
        assert_eq!(errors.len(), 2);
        let text_of = |call_id: &str| {
            errors
                .iter()
                .find(|(id, ..)| id == call_id)
                .map(|(_, error, _)| error.as_str())
                .unwrap()
        };
        assert!(text_of("unadmitted").starts_with("NOT EXECUTED"));
        assert!(text_of("unknown").starts_with("OUTCOME UNKNOWN"));
        assert!(text_of("unknown").contains("the run stopped before"));
        for (call_id, error, delivery_unavailable) in &errors {
            assert!(delivery_unavailable, "{call_id}");
            assert!(!error.contains("server restarted"), "{call_id}: {error}");
            assert!(!error.contains("earlier run"), "{call_id}: {error}");
        }
    }

    #[tokio::test]
    async fn repair_leaves_a_delivered_call_alone() {
        let (svc, id, turn_id) = running_turn("repair-delivered").await;
        request_call(&svc, &id, turn_id, "done").await;
        svc.emit_event(
            &id,
            SessionEvent::ToolError {
                turn_id,
                call_id: "done".into(),
                error: "already answered".into(),
                delivery_unavailable: false,
                at: now_ms(),
            },
        )
        .await
        .unwrap();
        let before = svc.get_events(&id, None, None).await.unwrap().len();

        assert_eq!(
            svc.repair_tool_calls(&id, turn_id, &["done".to_string()])
                .await
                .unwrap(),
            0
        );
        assert_eq!(svc.get_events(&id, None, None).await.unwrap().len(), before);
    }

    #[tokio::test]
    async fn repair_is_broadcast_in_sequence() {
        let (svc, id, turn_id) = running_turn("repair-broadcast").await;
        request_call(&svc, &id, turn_id, "a").await;
        let mut rx = svc.subscribe(&id).await.unwrap();

        svc.repair_tool_calls(&id, turn_id, &["a".to_string()])
            .await
            .unwrap();
        let repaired = timeout(Duration::from_secs(1), rx.recv())
            .await
            .expect("the repair must be broadcast")
            .unwrap();
        assert!(matches!(
            &repaired.event,
            SessionEvent::ToolError { call_id, .. } if call_id == "a"
        ));

        let next = svc.emit_event(&id, run_finished("r1")).await.unwrap();
        assert_eq!(next, repaired.seq + 1);
    }

    #[tokio::test]
    async fn late_receipt_after_repair_is_accepted() {
        let (svc, id, turn_id) = running_turn("repair-late").await;
        request_call(&svc, &id, turn_id, "late").await;
        let attempt_id = admit_call(&svc, &id, turn_id, "late").await;
        svc.repair_tool_calls(&id, turn_id, &["late".to_string()])
            .await
            .unwrap();

        svc.commit_tool_execution(
            &id,
            SessionEvent::ToolExecutionSettled {
                key: execution_key(turn_id, "late"),
                attempt_id,
                settlement: ToolExecutionSettlement::Succeeded,
                at: now_ms(),
            },
        )
        .await
        .expect("the execution owner may still report what it observed");

        let snapshot = svc.store.load_recovery_events(&id).await.unwrap();
        let reduction = crate::session::reduction::reduce_recovery_run(&snapshot).unwrap();
        let report = crate::session::boundary_repair::repair_boundary(
            svc.store.as_ref(),
            &id,
            &reduction,
            None,
        )
        .await
        .unwrap();
        assert_eq!(report.appended, 0, "a repaired call is answered once");
    }
}
