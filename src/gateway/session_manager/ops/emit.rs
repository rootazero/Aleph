use super::{SessionManager, SessionState};
use crate::memory::store::raw_memory::{RawMemory, RawMemoryStore};
#[cfg(test)]
use crate::memory::store::raw_memory::{RawMemorySource, SessionEndReason};
use crate::scope::ScopeAttribution;
use crate::sync_primitives::Arc;

impl SessionManager {
    pub(super) fn emit_session_updated(&self, session_key: &str) {
        if let Some(bus) = &self.event_bus {
            // Session mutations are independent of any active execution run.
            let frame = crate::gateway::events::GatewayEventFrame::SessionUpdated {
                session_key: session_key.to_string(),
                origin_channel: None,
                origin_run_id: None,
            };
            let _ = bus.publish_frame(&frame);
        }
    }

    pub(super) fn emit_session_lifecycle_changed(
        &self,
        session_key: &str,
        old_state: Option<&SessionState>,
        new_state: &str,
        reason: Option<&str>,
    ) {
        if let Some(bus) = &self.event_bus {
            let frame = crate::gateway::events::GatewayEventFrame::SessionLifecycleChanged {
                session_key: session_key.to_string(),
                old_state: old_state.map(|s| s.to_string()),
                new_state: new_state.to_string(),
                reason: reason.map(|s| s.to_string()),
            };
            let _ = bus.publish_frame(&frame);
        }
    }

    /// Raw persistence uses the session writer even when derived admission is closed.
    pub(crate) async fn capture_session_end(
        &self,
        writer: Arc<dyn RawMemoryStore>,
        raw: RawMemory,
        scope: Option<ScopeAttribution>,
        resume_snapshot: bool,
        switched: bool,
    ) {
        capture_session_end(
            self.memory_runtime
                .as_ref()
                .and_then(std::sync::Weak::upgrade),
            writer,
            raw,
            scope,
            resume_snapshot,
            switched,
        )
        .await;
    }
}

pub(crate) async fn capture_session_end(
    runtime: Option<Arc<crate::memory::runtime::MemoryRuntime>>,
    writer: Arc<dyn RawMemoryStore>,
    raw: RawMemory,
    scope: Option<ScopeAttribution>,
    resume_snapshot: bool,
    switched: bool,
) {
    if switched {
        let Some(key) = raw
            .session_id
            .as_deref()
            .and_then(crate::routing::session_key::SessionKey::parse)
        else {
            return;
        };
        let owner = scope.as_ref().map(|s| s.owner_user_id.as_str());
        let mut segments = crate::memory::project_scope::history::recorded(&key, owner)
            .await
            .into_iter()
            .peekable();
        while let Some(segment) = segments.next() {
            let tail = segment.tail(64);
            let part = RawMemory::new(tail, raw.source.clone())
                .with_agent(segment.partition)
                .with_session(key.to_key_string());
            if segments.peek().is_some() {
                // Only the last segment owns the session's single resume slot.
                // Preserve previous tails separately for background extraction.
                emit_raw(writer.clone(), part).await;
            } else {
                capture_partition(
                    runtime.clone(),
                    writer.clone(),
                    part,
                    scope.clone(),
                    resume_snapshot,
                )
                .await;
            }
        }
        return;
    }
    capture_partition(runtime, writer, raw, scope, resume_snapshot).await;
}

async fn capture_partition(
    runtime: Option<Arc<crate::memory::runtime::MemoryRuntime>>,
    writer: Arc<dyn RawMemoryStore>,
    raw: RawMemory,
    scope: Option<ScopeAttribution>,
    resume_snapshot: bool,
) {
    if raw.content.is_empty() {
        return;
    }
    if let Some(runtime) = runtime {
        if let Ok(operation) = runtime.operation() {
            match operation.spawn_session_end(writer.clone(), raw.clone(), scope, resume_snapshot) {
                Ok(()) => return,
                Err(error) => tracing::warn!("session-end derived scheduling failed: {error}"),
            }
        }
    }
    emit_raw(writer, raw).await;
}

/// Standalone raw fixture entry; derived services require explicit runtime injection.
#[cfg(test)]
pub(crate) async fn emit_session_end_raw(
    writer: Arc<dyn RawMemoryStore>,
    agent_id: String,
    session_id: String,
    tail: String,
    reason: SessionEndReason,
    _owner_user_id: Option<String>,
    _scope_id: Option<String>,
) {
    if tail.is_empty() {
        return;
    }
    emit_raw(
        writer,
        RawMemory::new(tail, RawMemorySource::SessionEnd { reason })
            .with_agent(agent_id)
            .with_session(session_id),
    )
    .await;
}

async fn emit_raw(writer: Arc<dyn RawMemoryStore>, raw: RawMemory) {
    if let Err(error) = writer.insert_raw_memory(&raw).await {
        tracing::warn!("session_end raw_memory write failed: {error}");
    }
}
