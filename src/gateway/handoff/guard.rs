//! Legacy summaries and raw ranges have no per-agent transfer evidence.
use super::{desktop_key, AdmittedTurn};
use crate::gateway::{router::SessionKey, session_store::SessionStore};
use aleph_protocol::chat_handoff::AgentBinding;

fn original_binding(key: &SessionKey, binding: &AgentBinding) -> bool {
    binding.revision == 0 && binding.agent_id == key.agent_id()
}

/// A registered turn pins its binding until its tools finish.
pub(crate) fn original_turn(key: &SessionKey) -> bool {
    !desktop_key(key)
        || AdmittedTurn::for_continuation(key)
            .is_some_and(|turn| original_binding(key, &turn.binding))
}

/// Detached work and reads of other sessions cannot borrow the caller's turn.
pub(crate) async fn original_session(store: &dyn SessionStore, key: &SessionKey) -> bool {
    !desktop_key(key)
        || matches!(store.chat_binding(key).await, Ok(Some(binding)) if original_binding(key, &binding))
}

pub(crate) const RAW_HISTORY_DENIED: &str =
    "handoff: original session history is not authorized for this operation";

pub(crate) fn tool_turn(session: &str) -> Option<(String, AdmittedTurn)> {
    AdmittedTurn::current(&SessionKey::from_key_string(session)?)
}

pub(crate) async fn require_original(
    key: &SessionKey,
    rpc_store: Option<&dyn SessionStore>,
) -> anyhow::Result<()> {
    if desktop_key(key) {
        let allowed = match rpc_store {
            Some(store) => original_session(store, key).await,
            None => match AdmittedTurn::for_continuation(key) {
                Some(turn) if original_binding(key, &turn.binding) => {
                    turn.revalidate(None).await.is_ok()
                }
                _ => false,
            },
        };
        anyhow::ensure!(allowed, RAW_HISTORY_DENIED);
    }
    Ok(())
}

/// The tool frame names the stable chat. The turn context can name its executor.
pub(crate) async fn restricted_memory_chat(session: &str) -> Option<String> {
    if let Some(ctx) = crate::tools::turn_context::current_turn_context() {
        if let Some(turn) = AdmittedTurn::capture_tool(&ctx.run_id, &ctx.session_key) {
            if !original_binding(&turn.chat_key, &turn.binding) {
                return Some(turn.chat_key.to_key_string());
            }
        }
    }
    let frame = crate::context::fabric::tool_admission::context_access();
    let stable = match &frame {
        Ok(Some(frame)) => frame.caller.session_id(),
        Ok(None) => session,
        Err(_) => return Some(session.to_owned()),
    };
    for candidate in [Some(stable), (session != stable).then_some(session)]
        .into_iter()
        .flatten()
    {
        if let Some(key) = SessionKey::from_key_string(candidate) {
            if require_original(&key, None).await.is_err() {
                return Some(candidate.to_owned());
            }
        }
    }
    None
}

tokio::task_local! {
    pub(crate) static MEMORY_SESSIONS: std::sync::Arc<dyn SessionStore>;
}

pub(crate) struct MemorySources {
    sessions: Option<std::sync::Arc<dyn SessionStore>>,
    decisions: std::collections::HashMap<String, bool>,
}

impl MemorySources {
    pub(crate) fn current() -> Self {
        Self::new(
            MEMORY_SESSIONS
                .try_with(std::sync::Arc::clone)
                .ok()
                .or_else(AdmittedTurn::current_sessions),
        )
    }

    pub(crate) fn new(sessions: Option<std::sync::Arc<dyn SessionStore>>) -> Self {
        Self {
            sessions,
            decisions: Default::default(),
        }
    }

    pub(crate) async fn allows(&mut self, source: &str) -> bool {
        if let Some(known) = self.decisions.get(source) {
            return *known;
        }
        let key = SessionKey::from_key_string(source);
        let visible = !source.is_empty()
            && !crate::research::is_private_session(source)
            && match self.sessions.as_deref() {
                Some(store) => {
                    crate::gateway::visibility::ambient_transcript_visible(store, source).await
                        && match key {
                            Some(key) => original_session(store, &key).await,
                            None => true,
                        }
                }
                None => !key.as_ref().is_some_and(desktop_key),
            };
        self.decisions.insert(source.to_owned(), visible);
        visible
    }
}

// Keep this permit through reset: the event journal is retired before the
// message projection is drained, and neither can authorize a new stale read.
pub(crate) async fn retire_compression(
    store: &dyn SessionStore,
    key: &SessionKey,
) -> Option<tokio::sync::OwnedMutexGuard<u64>> {
    let mut generation = store
        .compression_slot(&key.to_key_string())?
        .lock_owned()
        .await;
    *generation += 1;
    Some(generation)
}

pub(crate) struct CompressionRead<'a> {
    store: &'a dyn SessionStore,
    key: &'a SessionKey,
    slot: std::sync::Arc<tokio::sync::Mutex<u64>>,
    generation: u64,
}

impl<'a> CompressionRead<'a> {
    pub(crate) async fn begin(store: &'a dyn SessionStore, key: &'a SessionKey) -> Option<Self> {
        let slot = store.compression_slot(&key.to_key_string())?;
        let generation = *slot.lock().await;
        original_session(store, key).await.then_some(Self {
            store,
            key,
            slot,
            generation,
        })
    }

    pub(crate) async fn commit(&self) -> Option<tokio::sync::MutexGuard<'_, u64>> {
        let generation = self.slot.lock().await;
        (*generation == self.generation && original_session(self.store, self.key).await)
            .then_some(generation)
    }
}

pub(crate) async fn admit_delegation(
    context: &crate::gateway::context::GatewayContext,
    key: &SessionKey,
    target: &std::sync::Arc<crate::gateway::agent_instance::AgentInstance>,
) -> Result<Option<AdmittedTurn>, super::HandoffError> {
    use super::HandoffError;
    if !desktop_key(key) {
        return Ok(None);
    }
    let user = crate::gateway::visibility::ambient_principal().ok_or(HandoffError::Forbidden)?;
    let sessions = context.session_store();
    let agents = context.agent_registry();
    let binding = sessions
        .chat_binding(key)
        .await?
        .ok_or(HandoffError::Forbidden)?;
    if !original_binding(key, &binding)
        || !std::sync::Arc::ptr_eq(sessions, &target.session_store())
    {
        return Err(HandoffError::Conflict);
    }
    let turn = AdmittedTurn::from_verified(key, binding, user, sessions, agents)?;
    turn.revalidate(Some(target)).await?;
    Ok(Some(turn))
}
