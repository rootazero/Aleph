//! Replay persisted workflow child events into the initiating memory partition.
//! The append observer only schedules work. Recovery reads the same ordered log,
//! never a copy of a prompt, an ambient scope, or the agent's execution state.
use crate::error::{AlephError, Result};
use crate::memory::extensions::types::{CaptureCtx, CaptureDecision};
use crate::memory::extensions::MemoryExtensionRegistry;
use crate::memory::namespace::NamespaceScope;
use crate::memory::runtime::MemoryRuntime;
use crate::memory::store::raw_memory::{
    RawMemory, RawMemorySource, RawMemoryStore, WorkflowMemoryObserver,
};
use crate::session::events::{SessionEvent, SessionEventRecord};
use crate::session::observer::SessionEventObserver;
use crate::session::service::{SessionId, SessionService};
use crate::tasks::coordination::store::archive as store;
use rusqlite::Connection;
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock, RwLock, Weak};
use std::time::Duration;
pub use store::{bind_dispatch, run_state, ArchiveState, ArchiveTarget};
use tokio::sync::{mpsc, Mutex as AsyncMutex};

use crate::tools::result_store::{global_tool_result_store, ToolResultStore};
pub(crate) mod original;

const CHUNK_BYTES: usize = 16 * 1024;

fn parts(mut text: &str) -> impl Iterator<Item = &str> {
    std::iter::from_fn(move || {
        if text.is_empty() {
            return None;
        }
        let (part, rest) = text.split_at(text.floor_char_boundary(CHUNK_BYTES));
        text = rest;
        Some(part)
    })
}

#[derive(Default)]
struct Index {
    children: HashSet<String>,
    turns: HashMap<String, String>,
}

impl Index {
    fn add(&mut self, child: String, turn: String) {
        self.children.insert(child.clone());
        self.turns.insert(turn, child);
    }
}

type Policy = Arc<dyn Fn() -> futures::future::BoxFuture<'static, bool> + Send + Sync>;

pub struct WorkflowArchive {
    db: RwLock<Weak<AsyncMutex<Connection>>>,
    service: Weak<dyn SessionService>,
    enabled: Policy,
    registry: Arc<MemoryExtensionRegistry>,
    runtime: Option<Weak<MemoryRuntime>>,
    index: RwLock<Index>,
    pending: Mutex<HashSet<SessionId>>,
    journal_gaps: Mutex<HashSet<SessionId>>,
    send: mpsc::UnboundedSender<SessionId>,
    writer: AsyncMutex<()>,
}

#[async_trait::async_trait]
impl WorkflowMemoryObserver for WorkflowArchive {
    async fn deleted(&self, generation: &str) -> Result<()> {
        store::deleted(&*self.database()?.lock_owned().await, generation)
    }

    fn captures(&self, session: Option<&str>) -> bool {
        self.caller().is_some()
            || session.is_some_and(|key| {
                self.index
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .children
                    .contains(key)
            })
    }
}

impl SessionEventObserver for WorkflowArchive {
    fn on_appended(&self, id: &SessionId, _: &SessionEventRecord) {
        self.queue(id);
    }
}

impl WorkflowArchive {
    fn database(&self) -> Result<Arc<AsyncMutex<Connection>>> {
        self.db
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .upgrade()
            .ok_or_else(|| AlephError::other("Workflow archive unavailable"))
    }

    pub async fn attach_session_observer(
        service: &Arc<dyn SessionService>,
        db: Arc<AsyncMutex<Connection>>,
        config: Arc<tokio::sync::RwLock<crate::Config>>,
        registry: Arc<MemoryExtensionRegistry>,
        runtime: &Arc<MemoryRuntime>,
    ) -> Result<()> {
        Self::start(
            service,
            db,
            Arc::new(move || {
                let config = config.clone();
                Box::pin(async move { config.read().await.effective_memory_enabled() })
            }),
            registry,
            Some(Arc::downgrade(runtime)),
        )
        .await
    }

    pub(crate) async fn start(
        service: &Arc<dyn SessionService>,
        db: Arc<AsyncMutex<Connection>>,
        enabled: Policy,
        registry: Arc<MemoryExtensionRegistry>,
        runtime: Option<Weak<MemoryRuntime>>,
    ) -> Result<()> {
        let slot = service
            .workflow_archive_slot()
            .ok_or_else(|| AlephError::other("session service cannot observe workflow events"))?;
        let mut index = Index::default();
        for (child, turn) in store::children(&*db.lock().await)? {
            index.add(child, turn);
        }
        // The session service survives a Tasks restart. Rebind the observer
        // without retaining the previous generation's SQLite connection.
        if let Some(archive) = slot.get() {
            *archive.db.write().unwrap_or_else(|e| e.into_inner()) = Arc::downgrade(&db);
            *archive.index.write().unwrap_or_else(|e| e.into_inner()) = index;
            archive.recover_children();
            return Ok(());
        }
        let (send, mut receive) = mpsc::unbounded_channel();
        let archive = Arc::new(Self {
            db: RwLock::new(Arc::downgrade(&db)),
            service: Arc::downgrade(service),
            enabled,
            registry,
            runtime,
            index: RwLock::new(index),
            pending: Mutex::default(),
            journal_gaps: Mutex::default(),
            send,
            writer: AsyncMutex::new(()),
        });
        slot.set(archive.clone())
            .map_err(|_| AlephError::other("workflow archive already installed"))?;
        if let Some(writer) = service.raw_memory_writer() {
            if let Some(link) = writer.workflow_link() {
                let observer: Arc<dyn WorkflowMemoryObserver> = archive.clone();
                *link.write().unwrap_or_else(|e| e.into_inner()) = Some(Arc::downgrade(&observer));
            }
        }
        let weak = Arc::downgrade(&archive);
        tokio::spawn(async move {
            while let Some(child) = receive.recv().await {
                let Some(archive) = weak.upgrade() else { break };
                archive
                    .pending
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&child);
                if matches!(archive.flush_once(&child).await, Ok(None) | Err(_)) {
                    // A failed memory write must never re-enter dispatch or block other children.
                    let retry = weak.clone();
                    tokio::spawn(async move {
                        tokio::time::sleep(Duration::from_secs(5)).await;
                        if let Some(archive) = retry.upgrade() {
                            archive.queue(&child);
                        }
                    });
                }
            }
        });
        archive.recover_children();
        Ok(())
    }
    fn recover_children(&self) {
        for key in &self
            .index
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .children
        {
            if let Some(child) = SessionId::parse(key) {
                self.queue(&child);
            }
        }
    }

    pub(crate) fn get(service: &dyn SessionService) -> Option<&Arc<Self>> {
        service.workflow_archive_slot().and_then(OnceLock::get)
    }

    fn queue(&self, child: &SessionId) {
        if self
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(child.clone())
        {
            let _ = self.send.send(child.clone());
        }
    }

    pub(crate) fn contains(&self, child: &SessionId) -> bool {
        self.index
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .children
            .contains(&child.to_key_string())
    }

    /// Capture the actual harness caller before either background or fan-out spawn.
    /// The shared SubagentTool's parent_session_id always names the *root*.
    pub(crate) fn caller(&self) -> Option<String> {
        let admission = crate::context::fabric::tool_admission::context_access().ok()?;
        let index = self.index.read().unwrap_or_else(|e| e.into_inner());
        if let Some(frame) = admission {
            let caller = frame.caller;
            if index.children.contains(caller.session_id()) {
                return Some(caller.session_id().to_string());
            }
        }
        let identity = crate::approval::current_call_identity()?;
        index.turns.get(&identity.turn_id.to_string()).cloned()
    }

    pub(crate) async fn register(
        &self,
        root: &str,
        request: Option<&str>,
        parent: Option<&str>,
        child: &SessionId,
        turn: &uuid::Uuid,
    ) -> Result<bool> {
        if request.is_none() && parent.is_none() {
            return Ok(false);
        }
        let key = child.to_key_string();
        let turn = turn.to_string();
        let database = match self.database() {
            Ok(database) => database,
            Err(_) if parent.is_none() => return Ok(false),
            Err(error) => return Err(error),
        };
        let registered = store::register(
            &*database.lock_owned().await,
            root,
            request,
            parent,
            &key,
            &turn,
        )?;
        if registered {
            self.index
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .add(key, turn);
        }
        Ok(registered)
    }

    pub(crate) async fn task_range(
        &self,
        child: &SessionId,
        offset: usize,
        len: usize,
    ) -> Result<()> {
        store::task_range(
            &*self.database()?.lock_owned().await,
            &child.to_key_string(),
            offset,
            len,
        )
    }

    pub(crate) async fn journal_failed(&self, child: &SessionId) {
        // Keep only the identity until the metadata write commits. Queue before
        // awaiting so cancellation or a busy coordination DB cannot lose it.
        self.journal_gaps
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(child.clone());
        self.queue(child);
        let Ok(db) = self.database() else { return };
        if let Err(error) = self.persist_gap(&*db.lock_owned().await, child) {
            tracing::warn!(%error, %child, "Workflow journal failure will be recorded on retry");
        }
    }

    fn persist_gap(&self, db: &Connection, child: &SessionId) -> Result<()> {
        let mut gaps = self.journal_gaps.lock().unwrap_or_else(|e| e.into_inner());
        if gaps.contains(child) {
            store::journal_failed(db, &child.to_key_string())?;
            gaps.remove(child);
        }
        Ok(())
    }

    pub async fn flush(&self, child: &SessionId) -> Result<ArchiveState> {
        Ok(self
            .flush_once(child)
            .await?
            .unwrap_or(ArchiveState::Failed))
    }

    /// None requests another attempt. A journal gap is a durable failure even
    /// after every available event has been saved, so it needs no retry loop.
    async fn flush_once(&self, child: &SessionId) -> Result<Option<ArchiveState>> {
        let _guard = self.writer.lock().await;
        let key = child.to_key_string();
        let info = {
            let db = self.database()?.lock_owned().await;
            self.persist_gap(&db, child)?;
            store::lineage(&db, &key)?
                .ok_or_else(|| AlephError::other("unregistered workflow child"))?
        };
        if info.deleted {
            return Ok(Some(ArchiveState::Deleted));
        }
        if !info.enabled {
            return Ok(Some(ArchiveState::Disabled));
        }
        match self.replay(child, &info).await {
            Ok(state @ (ArchiveState::Disabled | ArchiveState::Deleted)) => {
                store::stop(&*self.database()?.lock_owned().await, &info.run, state)?;
                Ok(Some(state))
            }
            Err(error) => {
                tracing::warn!(%error, child=%key, "Workflow archive write failed");
                store::checkpoint(
                    &*self.database()?.lock_owned().await,
                    &key,
                    info.next_seq,
                    ArchiveState::Failed,
                )?;
                Ok(None)
            }
            Ok(state) => Ok(Some(state)),
        }
    }

    async fn replay(&self, child: &SessionId, info: &store::Lineage) -> Result<ArchiveState> {
        if !(self.enabled)().await {
            return Ok(ArchiveState::Disabled);
        }
        let service = self
            .service
            .upgrade()
            .ok_or_else(|| AlephError::other("session service stopped"))?;
        let raw = service
            .raw_memory_writer()
            .ok_or_else(|| AlephError::other("raw memory unavailable"))?;
        if raw.workflow_deleted(&info.generation).await? {
            return Ok(ArchiveState::Deleted);
        }
        let rows = service
            .get_events(child, Some(info.next_seq), None)
            .await
            .map_err(|e| AlephError::other(e.to_string()))?;
        if !rows.is_empty() {
            store::checkpoint(
                &*self.database()?.lock_owned().await,
                &info.child,
                info.next_seq,
                ArchiveState::Pending,
            )?;
        }
        let mut next = info.next_seq;
        for record in rows {
            if record.seq < next {
                continue;
            }
            // A lost checkpoint must not send saved or erased text to capture hooks again.
            if raw
                .workflow_event_recorded(&info.chunk_id(record.seq, 0))
                .await?
            {
                next = record.seq + 1;
                continue;
            }
            if let Some((kind, body)) = project(&record.event, info)? {
                let state = self
                    .save(&raw, info, child.agent_id(), record.seq, kind, body)
                    .await?;
                if state != ArchiveState::Saved {
                    return Ok(state);
                }
            }
            next = record.seq + 1;
        }
        if raw.workflow_deleted(&info.generation).await? {
            return Ok(ArchiveState::Deleted);
        }
        let state = if next == 0 {
            ArchiveState::Pending
        } else {
            ArchiveState::Saved
        };
        store::checkpoint(
            &*self.database()?.lock_owned().await,
            &info.child,
            next,
            state,
        )
    }

    async fn save(
        &self,
        writer: &Arc<dyn RawMemoryStore>,
        info: &store::Lineage,
        agent: &str,
        seq: u64,
        kind: &'static str,
        body: String,
    ) -> Result<ArchiveState> {
        if !(self.enabled)().await {
            return Ok(ArchiveState::Disabled);
        }
        let source = RawMemorySource::Delegation {
            child_agent_id: agent.to_owned(),
        };
        let mut raw = RawMemory::new(body, source.clone())
            .with_agent(&info.write_id)
            .with_session(&info.root);
        let context = CaptureCtx {
            agent_id: info.write_id.clone(),
            namespace: NamespaceScope::Owner,
            session_id: Some(info.root.clone()),
            source_hint: "delegation".into(),
        };
        let registry = self.registry.clone();
        let writer = writer.clone();
        let enabled = self.enabled.clone();
        let info = info.clone();
        let write = async move {
            if let CaptureDecision::Block { .. } =
                registry.dispatch_on_capture(&context, &mut raw).await?
            {
                return Ok(ArchiveState::Disabled);
            }
            // Only the filtered body crosses the extension boundary. Rebuild the
            // record to keep the pinned identity, scope and stable IDs immutable.
            let mut rows = Vec::new();
            let mut chunks = parts(&raw.content).enumerate().peekable();
            while let Some((part, body)) = chunks.next() {
                if !enabled().await {
                    return Ok(ArchiveState::Disabled);
                }
                let content = json!({"run":info.run,"step":info.step,"attempt":info.attempt,"dispatch":info.dispatch,
                    "parent":info.parent,"child":info.child,"seq":seq,"kind":kind,"part":part,
                    "last":chunks.peek().is_none(),"body":body}).to_string();
                let mut row = RawMemory::new(content, source.clone())
                    .with_agent(&info.write_id)
                    .with_session(&info.root);
                row.id = info.chunk_id(seq, part);
                rows.push(row);
            }
            if !rows.is_empty() {
                if !enabled().await {
                    return Ok(ArchiveState::Disabled);
                }
                writer.insert_workflow_event(rows).await?;
            }
            Ok(ArchiveState::Saved)
        };
        if let Some(runtime) = &self.runtime {
            let runtime = runtime
                .upgrade()
                .ok_or_else(|| AlephError::other("memory runtime stopped"))?;
            runtime.operation()?.run(write).await
        } else {
            write.await
        }
    }
}

// Scoped tools flatten JSON before admission. Scrub its fields as structured
// data, keeping the exact original spelling when no replacement was needed.
fn redact_tool_text(text: &str) -> String {
    if text.trim_start().starts_with(['{', '[']) {
        if let Ok(mut parsed) = serde_json::from_str::<serde_json::Value>(text) {
            let before = parsed.clone();
            scrub(&mut parsed, false);
            return if parsed == before {
                text.to_owned()
            } else {
                parsed.to_string()
            };
        }
    }
    crate::diagnostics::redact_secrets(text)
}

fn scrub(value: &mut serde_json::Value, unpack: bool) {
    use serde_json::Value;
    match value {
        Value::String(s) if unpack => *s = redact_tool_text(s),
        Value::String(s) => *s = crate::diagnostics::redact_secrets(s),
        Value::Array(items) => items.iter_mut().for_each(|v| scrub(v, unpack)),
        Value::Object(fields) => {
            for (key, item) in fields.iter_mut() {
                match key.to_ascii_lowercase().as_str() {
                    "password" | "api_key" | "apikey" | "authorization" | "token"
                    | "access_token" | "refresh_token" | "secret" | "thinking"
                    | "thinking_signature" | "reasoning" | "reasoning_content"
                    | "system_prompt" | "private_key" | "client_secret" | "cookie"
                    | "set-cookie" | "api-key" | "x-api-key" => *item = Value::String("***".into()),
                    _ => scrub(item, unpack),
                }
            }
        }
        _ => {}
    }
}

fn tool_body(mut value: serde_json::Value) -> String {
    scrub(&mut value, true);
    value.to_string()
}

fn project(event: &SessionEvent, info: &store::Lineage) -> Result<Option<(&'static str, String)>> {
    project_with_store(event, info, global_tool_result_store().as_ref())
}

fn project_with_store(
    event: &SessionEvent,
    info: &store::Lineage,
    results: Option<&Arc<ToolResultStore>>,
) -> Result<Option<(&'static str, String)>> {
    use crate::diagnostics::redact_secrets;
    use SessionEvent::*;
    let own = |turn: &uuid::Uuid| turn.to_string() == info.turn;
    let projected = match event {
        UserMessage {
            turn_id,
            content,
            synthetic: false,
            ..
        } if own(turn_id) => {
            let (start, len) = info
                .task
                .ok_or_else(|| AlephError::other("missing delegation bounds"))?;
            let text = content
                .text
                .get(start..start.saturating_add(len))
                .ok_or_else(|| AlephError::other("invalid delegation bounds"))?;
            ("delegation", redact_secrets(text))
        }
        AssistantMessage {
            turn_id, content, ..
        } if own(turn_id) && !content.text.is_empty() => ("reply", redact_secrets(&content.text)),
        ToolCallRequested {
            turn_id,
            call_id,
            name,
            input,
            ..
        } if own(turn_id) => (
            "call",
            tool_body(json!({"id":call_id,"name":name,"input":input})),
        ),
        ToolCallEffectiveInput {
            turn_id,
            call_id,
            input,
            ..
        } if own(turn_id) => (
            "effective_input",
            tool_body(json!({"id":call_id,"input":input})),
        ),
        ToolResult {
            turn_id,
            call_id,
            output,
            ..
        } if own(turn_id) => {
            let value = match output.metadata.workflow_result.as_deref() {
                Some(reference) => {
                    let store = results
                        .ok_or_else(|| AlephError::other("workflow result store unavailable"))?;
                    serde_json::Value::String(original::read(store, info, call_id, reference)?)
                }
                None => output.value.clone(),
            };
            ("result", tool_body(json!({"id":call_id,"output":value})))
        }
        ToolError {
            turn_id,
            call_id,
            error,
            ..
        } if own(turn_id) => ("error", tool_body(json!({"id":call_id,"error":error}))),
        ToolCallDenied {
            turn_id,
            call_id,
            reason,
            ..
        } if own(turn_id) => ("denied", tool_body(json!({"id":call_id,"reason":reason}))),
        Error {
            turn_id: Some(turn),
            message,
            ..
        } if own(turn) => ("error", redact_secrets(message)),
        _ => return Ok(None),
    };
    Ok(Some(projected))
}

#[cfg(test)]
mod event_tests;
#[cfg(test)]
mod replay_tests;
#[cfg(test)]
mod tests;
