//! Simple Execution Engine
//!
//! Provides `SimpleExecutionEngine` for use when full provider/tool integration
//! is not available. Emits placeholder responses with simulated streaming events.

use crate::sync_primitives::Arc;
use crate::sync_primitives::{AtomicU32, AtomicU64};
use std::collections::HashMap;

use async_trait::async_trait;
use tokio::sync::{mpsc, RwLock};
use tracing::{info, warn};

use super::{ActiveRun, ExecutionEngineConfig, ExecutionError, RunRequest, RunState, RunStatus};
use crate::gateway::agent_instance::{AgentInstance, AgentState};
use crate::gateway::event_emitter::{DynEventEmitter, EventEmitter, RunSummary, StreamEvent};
use crate::gateway::execution_adapter::{ChatRunCancellation, ExecutionAdapter};

/// Simple execution engine without full `AgentLoop` integration
/// Used when providers/tools are not available
pub struct SimpleExecutionEngine {
    config: ExecutionEngineConfig,
    active_runs: Arc<RwLock<HashMap<String, ActiveRun>>>,
    admission: crate::sync_primitives::KeyedAsyncLocks,
    event_bus: Option<Arc<crate::gateway::event_bus::GatewayEventBus>>,
}

async fn emit_simple_final_chunk<E: EventEmitter + Send + Sync>(
    emitter: &E,
    run_id: &str,
    seq: u64,
    chunk_index: u32,
) {
    let _ = emitter
        .emit(StreamEvent::ResponseChunk {
            run_id: run_id.to_owned(),
            seq,
            delta: String::new(),
            full_text: String::new(),
            chunk_index,
            is_final: true,
            is_intermediate: false,
        })
        .await;
}

impl SimpleExecutionEngine {
    /// Create a new simple execution engine
    #[must_use]
    pub fn new(config: ExecutionEngineConfig) -> Self {
        Self {
            config,
            active_runs: Arc::new(RwLock::new(HashMap::new())),
            admission: Default::default(),
            event_bus: None,
        }
    }

    /// Attach the global event bus so session updates reach UI clients
    /// (mirrors `ExecutionEngine::publish_session_updated`).
    #[must_use]
    pub fn with_event_bus(
        mut self,
        event_bus: Arc<crate::gateway::event_bus::GatewayEventBus>,
    ) -> Self {
        self.event_bus = Some(event_bus);
        self
    }

    /// Announce a session update on the global event bus. No-op without a bus.
    /// Same contract as `ExecutionEngine::publish_session_updated` (engine.rs),
    /// including the required `origin_run_id`.
    fn publish_session_updated(
        &self,
        session_key: &crate::gateway::router::SessionKey,
        origin_channel: Option<&str>,
        origin_run_id: &str,
    ) {
        if let Some(bus) = &self.event_bus {
            let frame = crate::gateway::events::GatewayEventFrame::SessionUpdated {
                session_key: session_key.to_key_string(),
                origin_channel: origin_channel
                    .filter(|c| !c.is_empty())
                    .map(|c| c.to_string()),
                origin_run_id: (!origin_run_id.is_empty()).then(|| origin_run_id.to_string()),
            };
            let _ = bus.publish_frame(&frame);
        }
    }

    /// Execute a run request with simulated response
    pub async fn execute<E: EventEmitter + Send + Sync + 'static>(
        &self,
        request: RunRequest,
        agent: Arc<AgentInstance>,
        emitter: Arc<E>,
    ) -> Result<(), ExecutionError> {
        self.execute_with_chat_cancellation(request, agent, emitter, None)
            .await
    }

    async fn execute_with_chat_cancellation<E: EventEmitter + Send + Sync + 'static>(
        &self,
        request: RunRequest,
        agent: Arc<AgentInstance>,
        emitter: Arc<E>,
        chat_cancellation: Option<&ChatRunCancellation>,
    ) -> Result<(), ExecutionError> {
        let Some(cancellation) = chat_cancellation else {
            return self.execute_inner(request, agent, emitter, None).await;
        };
        let result = self
            .execute_inner(request.clone(), agent, emitter.clone(), Some(cancellation))
            .await;
        // Failures before admission and after registration have one producer.
        // The simulator has no retry queue, so AgentBusy is terminal here too.
        super::run_loop::report_admission_denial(
            cancellation.finish(result),
            &request,
            emitter.as_ref(),
        )
        .await
    }

    async fn execute_inner<E: EventEmitter + Send + Sync + 'static>(
        &self,
        request: RunRequest,
        agent: Arc<AgentInstance>,
        emitter: Arc<E>,
        chat_cancellation: Option<&ChatRunCancellation>,
    ) -> Result<(), ExecutionError> {
        if request.owns_worktree() {
            return Err(ExecutionError::Failed(
                "owned worktree requires the mounted execution engine".into(),
            ));
        }
        if let Some(cancellation) = chat_cancellation {
            cancellation.check()?;
        }
        let cancel_token =
            chat_cancellation.map_or_else(Default::default, ChatRunCancellation::token);
        let run_id = request.run_id.clone();

        // Run-admission spend arm — this engine has no `admit_run` to gate
        // alongside, so this is its own first act, before it transitions the
        // agent to `Running` below. See `run_loop::deny_if_over_spend`'s
        // doc: a floor only the full `ExecutionEngine` honoured would not be
        // a floor. `_and_report`, not the bare predicate: this fires before
        // `RunAccepted` too, so see `deny_if_over_spend_and_report`'s doc for
        // why the caller cannot be left to find out any other way.
        if chat_cancellation.is_some() {
            super::run_loop::deny_if_over_spend(&request)?;
        } else {
            super::run_loop::deny_if_over_spend_and_report(&request, emitter.as_ref()).await?;
        }

        // Ensure the session row exists before any state transitions; tests and
        // fallback paths may run without the global SessionService initialized.
        // Scoped for the same reason the full engine scopes it — see
        // `run_loop::prepare_session_for_run`.
        let prepare_session = || async {
            super::run_loop::prepare_session_for_run(&agent, &request)
                .await
                .map_err(|error| {
                    ExecutionError::Failed(format!("session metadata preparation failed: {error}"))
                })
        };
        if chat_cancellation.is_none() {
            prepare_session().await?;
        }

        let admission_slot = self.admission.slot(&request.session_key.to_key_string());
        let admission_permit = admission_slot.lock().await;
        crate::gateway::handoff::check_registered_turn(&request.session_key, &run_id, &agent)
            .await?;

        // Atomically check Idle and transition to Running to close the TOCTOU
        // window between an is_idle() probe and the later set_state(Running).
        let started = if chat_cancellation.is_some() {
            tokio::select! {
                biased;
                _ = cancel_token.cancelled() => return Err(ExecutionError::Cancelled),
                started = agent.try_start_run(&run_id) => started,
            }
        } else {
            agent.try_start_run(&run_id).await
        };
        if !started {
            return Err(ExecutionError::AgentBusy(agent.id().to_string()));
        }

        // Create cancellation channel
        let (cancel_tx, mut cancel_rx) = mpsc::channel::<()>(1);

        // Register before any managed turn can create session metadata or append a message.
        {
            let mut runs = self.active_runs.write().await;
            if cancel_token.is_cancelled() {
                drop(runs);
                agent.set_state(AgentState::Idle).await;
                return Err(ExecutionError::Cancelled);
            }
            runs.insert(
                run_id.clone(),
                ActiveRun {
                    request: request.clone(),
                    has_feedback: crate::gateway::handlers::agent::AcceptedMessage::has_feedback(),
                    owned_worktree: false,
                    state: RunState::Running,
                    started_at: chrono::Utc::now(),
                    admitted_at: std::time::Instant::now(),
                    completed_at: None,
                    steps_completed: 0,
                    current_tool: None,
                    cancel_tx: Some(cancel_tx),
                    wake_cancellation: None,
                    cancel_token: cancel_token.clone(),
                    seq_counter: AtomicU64::new(0),
                    chunk_counter: AtomicU32::new(0),
                },
            );
        }

        drop(admission_permit);

        let turn_id = uuid::Uuid::new_v4();
        let execute_registered = async {
            if chat_cancellation.is_some() {
                prepare_session().await?;
            }
            // Emit run accepted event
            let _ = emitter
                .emit(StreamEvent::RunAccepted {
                    run_id: run_id.clone(),
                    session_key: request.session_key.to_key_string(),
                    accepted_at: chrono::Utc::now().to_rfc3339(),
                })
                .await;

            // Detect a brand-new session before persisting the first message so we
            // can announce it immediately (see the emit below).
            let is_first_message = agent
                .get_history(&request.session_key, Some(1))
                .await
                .is_empty();
            // Emit user message via SessionService (Task 7a — replaces direct
            // messages-table write so MessageProjector is the single writer).
            if let Some(svc) = crate::session::service::global_session_service() {
                let _ = svc
                    .emit_event(
                        &request.session_key,
                        crate::session::events::SessionEvent::UserMessage {
                            turn_id,
                            content: crate::session::events::MessageContent {
                                text: request.input.clone(),
                                blocks: Vec::new(),
                                thinking: None,
                                thinking_signature: None,
                            },
                            at: crate::session::events::now_ms(),
                            synthetic: false,
                            author_user_id: crate::scope::room_author_from_metadata(
                                &request.metadata,
                            ),
                        },
                    )
                    .await;
            } else {
                // Sole producer on this path (Task 7a — replaces the direct
                // messages-table write so MessageProjector is the single writer).
                // No handle means this UserMessage never reaches `messages`, and
                // no other surface will report the gap.
                warn!(
                    session_key = %request.session_key.to_key_string(),
                    "session/service capability absent; dropped UserMessage — see `al doctor`"
                );
            }

            // Announce the session the moment it's created (first message). Mirrors
            // the full ExecutionEngine path so clients that refresh their session
            // list on `SessionUpdated` (e.g. the Panel sidebar) show the new session
            // right away instead of only after the turn completes / a manual reload.
            if is_first_message {
                self.publish_session_updated(
                    &request.session_key,
                    request.metadata.get("channel_id").map(String::as_str),
                    &request.run_id,
                );
            }

            Ok(())
        };
        let setup_result = if chat_cancellation.is_some() {
            tokio::select! {
                biased;
                _ = cancel_token.cancelled() => Err(ExecutionError::Cancelled),
                result = execute_registered => result,
            }
        } else {
            execute_registered.await
        };

        // Execute with timeout
        let timeout_secs = request
            .timeout_secs
            .unwrap_or(self.config.default_timeout_secs);

        let result = match setup_result {
            Err(error) => Err(error),
            Ok(()) => tokio::select! {
            result = self.run_simple_loop(&run_id, &request, emitter.clone(), chat_cancellation.is_some()) => result,
            _ = cancel_token.cancelled(), if chat_cancellation.is_some() => Err(ExecutionError::Cancelled),
            _ = cancel_rx.recv() => {
                info!("Run {} cancelled", run_id);
                Err(ExecutionError::Cancelled)
            }
            _ = tokio::time::sleep(tokio::time::Duration::from_secs(timeout_secs)) => {
                warn!("Run {} timed out after {}s", run_id, timeout_secs);
                Err(ExecutionError::Timeout)
            }
            },
        };
        let result = match chat_cancellation {
            Some(cancellation) => cancellation.finish(result),
            None => result,
        };

        // Reset agent state so the agent can accept the next request.
        agent.set_state(AgentState::Idle).await;

        // Update run state and emit completion events
        let final_state = match &result {
            Ok(_) => RunState::Completed,
            Err(ExecutionError::Cancelled) => RunState::Cancelled,
            Err(e) => RunState::Failed {
                error: e.to_string(),
            },
        };
        let (started_at, steps_completed, final_chunk, final_seq) = {
            let mut runs = self.active_runs.write().await;
            if let Some(run) = runs.get_mut(&run_id) {
                run.state = final_state;
                run.completed_at = Some(chrono::Utc::now());
                run.cancel_tx = None;
                let final_chunk = (chat_cancellation.is_some() && result.is_ok())
                    .then(|| (run.next_seq(), run.next_chunk()));
                (
                    run.started_at,
                    run.steps_completed,
                    final_chunk,
                    run.next_seq(),
                )
            } else {
                (chrono::Utc::now(), 0, None, 0)
            }
        };

        let duration_ms = (chrono::Utc::now() - started_at).num_milliseconds().max(0) as u64;

        let final_result = match result {
            Ok(response) => {
                let response = &response;
                // Emit assistant message via SessionService (Task 7a — same
                // turn_id as the UserMessage above, mirrors one logical turn).
                if let Some(svc) = crate::session::service::global_session_service() {
                    let _ = svc
                        .emit_event(
                            &request.session_key,
                            crate::session::events::SessionEvent::AssistantMessage {
                                turn_id,
                                content: crate::session::events::MessageContent {
                                    text: (*response).clone(),
                                    blocks: Vec::new(),
                                    thinking: None,
                                    thinking_signature: None,
                                },
                                usage: None,
                                at: crate::session::events::now_ms(),
                                model: None,
                                model_provider: None,
                                model_generation: None,
                            },
                        )
                        .await;
                    if crate::gateway::handoff::desktop_key(&request.session_key) {
                        super::helpers::stamp_run_meta(
                            Some(svc.as_ref()),
                            &request.session_key,
                            &run_id,
                            None,
                            None,
                        )
                        .await;
                    }
                } else {
                    // Sole producer on this path — see the UserMessage branch
                    // above. No handle means this AssistantMessage never
                    // reaches `messages`.
                    warn!(
                        session_key = %request.session_key.to_key_string(),
                        "session/service capability absent; dropped AssistantMessage — see `al doctor`"
                    );
                }

                if let Some((seq, chunk_index)) = final_chunk {
                    emit_simple_final_chunk(emitter.as_ref(), &run_id, seq, chunk_index).await;
                }
                let _ = emitter
                    .emit(StreamEvent::RunComplete {
                        run_id: run_id.clone(),
                        seq: final_seq,
                        summary: RunSummary {
                            // 0 is correct: SimpleExecutionEngine is the
                            // simulated/fallback engine used when no API key
                            // is set — no real LLM call is made.
                            total_tokens: 0,
                            tool_calls: 0,
                            loops: steps_completed,
                            final_response: Some(response.clone()),
                            ..Default::default()
                        },
                        total_duration_ms: duration_ms,
                    })
                    .await;
                Ok(())
            }
            Err(e) if chat_cancellation.is_some() => Err(e),
            Err(e) => {
                let error_code = match &e {
                    ExecutionError::Timeout => "TIMEOUT".to_string(),
                    ExecutionError::Cancelled => "CANCELLED".to_string(),
                    _ => "INTERNAL_ERROR".to_string(),
                };
                let _ = emitter
                    .emit(StreamEvent::RunError {
                        run_id: run_id.clone(),
                        seq: final_seq,
                        error: e.to_string(),
                        receipt: Default::default(),
                        error_code: Some(error_code),
                        session_key: None,
                    })
                    .await;
                // Preserve the typed variant — see execute.rs for rationale.
                Err(e)
            }
        };

        // Clear the session-level "running" marker now that the final message
        // (or error receipt) has been persisted.
        agent.set_session_idle(&request.session_key).await;

        // Remove from active runs after a short delay (for status queries)
        let runs_clone = self.active_runs.clone();
        let run_id_clone = run_id.clone();
        tokio::spawn(async move {
            tokio::time::sleep(tokio::time::Duration::from_secs(5)).await;
            runs_clone.write().await.remove(&run_id_clone);
        });

        final_result
    }

    /// Simple loop that emits placeholder response
    async fn run_simple_loop<E: EventEmitter + Send + Sync>(
        &self,
        run_id: &str,
        request: &RunRequest,
        emitter: Arc<E>,
        defer_final_chunk: bool,
    ) -> Result<String, ExecutionError> {
        // Helper to get next seq
        let get_seq = || async {
            let runs = self.active_runs.read().await;
            runs.get(run_id).map_or(0, |r| r.next_seq())
        };

        let get_chunk = || async {
            let runs = self.active_runs.read().await;
            runs.get(run_id).map_or(0, |r| r.next_chunk())
        };

        // Emit reasoning
        let _ = emitter
            .emit(StreamEvent::Reasoning {
                run_id: run_id.to_string(),
                seq: get_seq().await,
                content: "Analyzing the request...".to_string(),
                is_complete: false,
            })
            .await;

        tokio::time::sleep(tokio::time::Duration::from_millis(100)).await;

        let _ = emitter
            .emit(StreamEvent::Reasoning {
                run_id: run_id.to_string(),
                seq: get_seq().await,
                content: " Processing complete.".to_string(),
                is_complete: true,
            })
            .await;

        // Update step count
        {
            let mut runs = self.active_runs.write().await;
            if let Some(run) = runs.get_mut(run_id) {
                run.steps_completed += 1;
            }
        }

        // Generate response
        let response = format!(
            "I received your message: \"{}\". This response is from the Gateway's simple execution engine. For full agent capabilities, configure a provider.",
            request.input
        );

        // Emit response chunks
        for chunk in response.chars().collect::<Vec<_>>().chunks(50) {
            let chunk_str: String = chunk.iter().collect();
            let _ = emitter
                .emit(StreamEvent::ResponseChunk {
                    run_id: run_id.to_string(),
                    seq: get_seq().await,
                    delta: chunk_str,
                    full_text: String::new(),
                    chunk_index: get_chunk().await,
                    is_final: false,
                    is_intermediate: false,
                })
                .await;
            tokio::time::sleep(tokio::time::Duration::from_millis(20)).await;
        }

        if !defer_final_chunk {
            emit_simple_final_chunk(emitter.as_ref(), run_id, get_seq().await, get_chunk().await)
                .await;
        }

        Ok(response)
    }

    /// Get the number of currently active (non-completed) runs
    pub async fn active_run_count(&self) -> usize {
        self.active_runs.read().await.len()
    }

    /// Get the status of a run
    pub async fn get_status(&self, run_id: &str) -> Option<RunStatus> {
        let runs = self.active_runs.read().await;
        runs.get(run_id).map(|run| RunStatus {
            run_id: run_id.to_string(),
            state: run.state.clone(),
            started_at: Some(run.started_at),
            completed_at: run.completed_at,
            steps_completed: run.steps_completed,
            current_tool: run.current_tool.clone(),
        })
    }

    /// Cancel a run
    pub async fn cancel(&self, run_id: &str) -> Result<(), ExecutionError> {
        let cancel_tx = {
            let runs = self.active_runs.read().await;
            match runs.get(run_id) {
                Some(run) => match run.cancel_tx {
                    Some(ref tx) => tx.clone(),
                    None => return Err(ExecutionError::RunNotActive(run_id.to_string())),
                },
                None => return Err(ExecutionError::RunNotFound(run_id.to_string())),
            }
        };
        // Lock released before await
        let _ = cancel_tx.send(()).await;
        info!("Sent cancellation signal for run {}", run_id);
        Ok(())
    }

    /// Cancel the `Running` run on `session_key`, if any. Mirrors
    /// [`super::engine::ExecutionEngine::cancel_session`] so `/stop` works
    /// against the provider-less fallback engine too.
    pub async fn cancel_session(
        &self,
        session_key: &crate::routing::session_key::SessionKey,
    ) -> Result<Option<String>, ExecutionError> {
        let target = {
            let runs = self.active_runs.read().await;
            super::steering::find_steering_target_id(&runs, "", session_key)
        };
        match target {
            Some(run_id) => {
                self.cancel(&run_id).await?;
                Ok(Some(run_id))
            }
            None => Ok(None),
        }
    }
}

impl Default for SimpleExecutionEngine {
    fn default() -> Self {
        Self::new(ExecutionEngineConfig::default())
    }
}

// ============================================================================
// ExecutionAdapter trait implementation
// ============================================================================

/// Implement `ExecutionAdapter` for `SimpleExecutionEngine`.
///
/// This allows `InboundMessageRouter` to use `SimpleExecutionEngine` via a trait object,
/// which is useful when providers/tools are not configured.
#[async_trait]
impl ExecutionAdapter for SimpleExecutionEngine {
    async fn execute(
        &self,
        request: RunRequest,
        agent: Arc<AgentInstance>,
        emitter: Arc<dyn EventEmitter + Send + Sync>,
    ) -> Result<(), ExecutionError> {
        // Wrap the dyn trait object in DynEventEmitter to make it Sized,
        // then delegate to the existing generic execute method
        let wrapper = Arc::new(DynEventEmitter::new(emitter));
        Self::execute(self, request, agent, wrapper).await
    }

    fn chat_run_cancellation(&self) -> Option<ChatRunCancellation> {
        Some(ChatRunCancellation::default())
    }

    async fn execute_chat_run(
        &self,
        request: RunRequest,
        agent: Arc<AgentInstance>,
        emitter: Arc<dyn EventEmitter + Send + Sync>,
        cancellation: ChatRunCancellation,
    ) -> Result<(), ExecutionError> {
        let emitter = Arc::new(DynEventEmitter::new(emitter));
        self.execute_with_chat_cancellation(request, agent, emitter, Some(&cancellation))
            .await
    }

    async fn cancel(&self, run_id: &str) -> Result<(), ExecutionError> {
        Self::cancel(self, run_id).await
    }

    async fn cancel_session(
        &self,
        session_key: &crate::routing::session_key::SessionKey,
    ) -> Result<Option<String>, ExecutionError> {
        Self::cancel_session(self, session_key).await
    }

    async fn get_status(&self, run_id: &str) -> Option<RunStatus> {
        Self::get_status(self, run_id).await
    }

    async fn active_run_count(&self) -> usize {
        Self::active_run_count(self).await
    }

    fn concurrency_snapshot(&self) -> super::ConcurrencySnapshot {
        // SimpleExecutionEngine uses a per-agent try_start_run gate, not the
        // run-lifetime ConcurrencyLimiter. Return an explicit zeroed snapshot so
        // metrics don't read as a plausible "0 of N slots" from a real limiter.
        super::ConcurrencySnapshot::default()
    }

    async fn lock_idle_session(
        &self,
        session_key: &str,
    ) -> Result<
        Option<tokio::sync::OwnedMutexGuard<()>>,
        crate::gateway::execution_adapter::SessionBusy,
    > {
        let permit = self.admission.slot(session_key).lock_owned().await;
        let busy = self.active_runs.read().await.values().any(|run| {
            matches!(run.state, RunState::Running)
                && run.request.session_key.to_key_string() == session_key
        });
        if busy {
            return Err(crate::gateway::execution_adapter::SessionBusy);
        }
        Ok(Some(permit))
    }

    fn running_sessions(&self) -> Vec<String> {
        // SimpleExecutionEngine has no per-session run registry; honest empty.
        Vec::new()
    }
}

#[cfg(test)]
mod cancellation_tests {
    use super::super::tests::{gate_test_agent, gate_test_request, TestEmitter};
    use super::*;

    #[tokio::test]
    async fn channel_only_run_cancels_without_an_unused_token() {
        let temp = tempfile::tempdir().unwrap();
        let agent = gate_test_agent(&temp, "simple-cancel").await;
        let session = crate::gateway::router::SessionKey::main("simple-cancel");
        let request = gate_test_request(&session, "simple-cancel-run");
        let engine = SimpleExecutionEngine::default();
        let emitter = Arc::new(TestEmitter::new());

        let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            tokio::join!(engine.execute(request, agent, emitter), async {
                loop {
                    let runs = engine.active_runs.read().await;
                    if let Some(run) = runs.get("simple-cancel-run") {
                        assert!(!run.cancel_token.is_cancelled());
                        break;
                    }
                    drop(runs);
                    tokio::task::yield_now().await;
                }
                engine.cancel("simple-cancel-run").await.unwrap();
            })
        })
        .await
        .expect("channel cancellation must terminate the simple run");
        assert!(matches!(result, Err(ExecutionError::Cancelled)));
        assert!(matches!(
            engine.get_status("simple-cancel-run").await.unwrap().state,
            RunState::Cancelled
        ));
    }
}
