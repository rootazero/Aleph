//! Execution-side access to the session's invocation facts.

use std::future::Future;
use std::sync::{Arc, Mutex, OnceLock};
use uuid::Uuid;

use crate::approval::CallIdentity;
use crate::capability::backend::TOOL_NAMESPACE;
use crate::capability::descriptor::CapabilityId;
use crate::executor::ToolRegistry;
use crate::session::events::{now_ms, SessionEvent, Timestamp};
use crate::session::tool_execution::{
    ReplayAttestation, ToolExecutionAttempt, ToolExecutionCommit, ToolExecutionInputEvidence,
    ToolExecutionKey, ToolExecutionSettlement,
};
use crate::session::{SessionError, SessionId, SessionService};
use crate::tools::service::ToolError;

#[derive(Clone)]
pub(crate) struct ExecutionJournal {
    service: Arc<dyn SessionService>,
    session: SessionId,
    key: ToolExecutionKey,
    request_seq: Arc<OnceLock<u64>>,
    attempt_id: Option<Uuid>,
    fault: Arc<Mutex<Option<SessionError>>>,
    replay: Option<ReplayAttestation>,
    audited_read: bool,
    entry_authorization: Option<Arc<dyn Fn() -> Result<(), ToolError> + Send + Sync>>,
}

tokio::task_local! {
    static JOURNAL: ExecutionJournal;
    static HANDLER_JOURNAL: Option<ExecutionJournal>;
}

impl ExecutionJournal {
    pub(crate) fn new(
        service: Arc<dyn SessionService>,
        session: SessionId,
        key: ToolExecutionKey,
    ) -> Self {
        Self {
            service,
            session,
            key,
            request_seq: Arc::default(),
            attempt_id: None,
            fault: Arc::default(),
            replay: None,
            audited_read: false,
            entry_authorization: None,
        }
    }

    pub(crate) fn with_canonical_descriptor(
        mut self,
        descriptor: &crate::tools::descriptor::ToolCapabilityDescriptor,
    ) -> Self {
        self.audited_read = matches!(
            descriptor.source,
            crate::tools::service::ToolSource::Builtin
        ) && descriptor.idempotent
            && crate::tools::adapters::registry_adapter::READ_ONLY_TOOLS
                .contains(&descriptor.name.as_str());
        self
    }

    pub(crate) fn with_replay_attestation(mut self, replay: ReplayAttestation) -> Self {
        self.replay = Some(replay);
        self
    }

    pub(crate) fn with_entry_authorization(
        mut self,
        authorize: impl Fn() -> Result<(), ToolError> + Send + Sync + 'static,
    ) -> Self {
        self.entry_authorization = Some(Arc::new(authorize));
        self
    }

    pub(crate) fn validate_entry_authorization(&self) -> Result<(), ToolError> {
        self.entry_authorization
            .as_ref()
            .map_or(Ok(()), |authorize| authorize())
    }

    pub(crate) async fn open(&self, request: SessionEvent) -> Result<(), SessionError> {
        self.open_request(request, None).await
    }

    async fn open_request(
        &self,
        request: SessionEvent,
        parent: Option<ToolExecutionKey>,
    ) -> Result<(), SessionError> {
        self.open_with_prefix(Vec::new(), request, parent, now_ms())
            .await?;
        Ok(())
    }

    pub(crate) async fn open_with_prefix(
        &self,
        mut events: Vec<SessionEvent>,
        request: SessionEvent,
        parent: Option<ToolExecutionKey>,
        at: Timestamp,
    ) -> Result<Vec<u64>, SessionError> {
        let index = events.len();
        events.extend([request, self.marker(parent, at)]);
        let seqs = self.service.emit_batch(&self.session, events, None).await?;
        let seq = seqs
            .get(index)
            .ok_or_else(|| SessionError::Other("missing tool request sequence".into()))?;
        self.request_seq
            .set(*seq)
            .map_err(|_| SessionError::Other("tool journal already opened".into()))?;
        Ok(seqs)
    }

    pub(crate) fn request_sequence(&self) -> Option<u64> {
        self.request_seq.get().copied()
    }

    pub(crate) fn in_handler() -> Option<Self> {
        HANDLER_JOURNAL.try_with(Clone::clone).ok().flatten()
    }

    /// Only the admitted handler can bind a fold to its durable request.
    /// The enclosing scope alone also exists before dispatch and after return.
    pub(crate) fn compact_dispatch(
        &self,
        session: &SessionId,
        service: &Arc<dyn SessionService>,
    ) -> Result<(crate::session::replay::ReplayDispatch, Uuid), SessionError> {
        let denied =
            || SessionError::Other("compaction journal does not match the admitted request".into());
        if &self.session != session
            || !Arc::ptr_eq(&self.service, service)
            || !Self::current()
                .is_some_and(|current| Arc::ptr_eq(&current.request_seq, &self.request_seq))
        {
            return Err(denied());
        }
        Ok((
            crate::session::replay::ReplayDispatch {
                key: self.key.clone(),
                request_seq: self.request_sequence().ok_or_else(denied)?,
            },
            self.attempt_id.ok_or_else(denied)?,
        ))
    }

    pub(crate) async fn dispatch_child<T>(
        &self,
        name: &str,
        handler: impl Future<Output = Result<T, ToolError>>,
    ) -> Result<T, ToolError> {
        self.dispatch_child_typed(name, handler, |error| error)
            .await
    }

    pub(crate) async fn dispatch_child_with_claim<T>(
        &self,
        name: &str,
        claim: crate::tools::concurrency::ConcurrencyClaim,
        handler: impl Future<Output = Result<T, ToolError>>,
    ) -> Result<T, ToolError> {
        self.dispatch_child_inner(name, Some(claim), handler, |error| error)
            .await
    }

    pub(crate) async fn dispatch_child_typed<T, E>(
        &self,
        name: &str,
        handler: impl Future<Output = Result<T, E>>,
        storage_failure: impl Fn(ToolError) -> E,
    ) -> Result<T, E> {
        self.dispatch_child_inner(name, None, handler, storage_failure)
            .await
    }

    async fn dispatch_child_inner<T, E>(
        &self,
        name: &str,
        claim: Option<crate::tools::concurrency::ConcurrencyClaim>,
        handler: impl Future<Output = Result<T, E>>,
        storage_failure: impl Fn(ToolError) -> E,
    ) -> Result<T, E> {
        let child = Self::new(
            self.service.clone(),
            self.session.clone(),
            ToolExecutionKey {
                turn_id: self.key.turn_id,
                call_id: Uuid::new_v4().to_string(),
            },
        );
        let request = SessionEvent::ToolCallRequested {
            turn_id: child.key.turn_id,
            call_id: child.key.call_id.clone(),
            name: name.into(),
            input: serde_json::Value::Null,
            identity: None,
            at: now_ms(),
        };
        child
            .open_request(request, Some(self.key.clone()))
            .await
            .map_err(|error| storage_failure(self.fail(error, name)))?;
        let turn_id = child.key.turn_id;
        let scheduled = claim.map(|claim| (child.key.call_id.clone(), claim));
        let result = Self::scope(
            Some(child.clone()),
            crate::tools::concurrency::with_scheduled_claim(turn_id, scheduled, handler),
        )
        .await
        .map_err(|error| storage_failure(self.fail(error, name)))?;
        child
            .finish_operation(result.is_ok())
            .await
            .map_err(|error| storage_failure(self.fail(error, name)))?;
        result
    }

    pub(crate) async fn start_operation(
        name: &str,
        owner_user_id: Option<String>,
    ) -> Result<Self, SessionError> {
        let service = crate::session::service::global_session_service()
            .ok_or_else(|| SessionError::Other("session service unavailable".into()))?;
        Self::start_tracked_operation(service, name, owner_user_id, Uuid::new_v4().to_string())
            .await
    }

    pub(crate) async fn start_tracked_operation(
        service: Arc<dyn SessionService>,
        name: &str,
        owner_user_id: Option<String>,
        call_id: String,
    ) -> Result<Self, SessionError> {
        let journal = Self::new(
            service,
            SessionId::tool_operation(),
            ToolExecutionKey {
                turn_id: Uuid::new_v4(),
                call_id,
            },
        );
        let at = now_ms();
        let request = SessionEvent::ToolCallRequested {
            turn_id: journal.key.turn_id,
            call_id: journal.key.call_id.clone(),
            name: name.into(),
            input: serde_json::Value::Null,
            identity: None,
            at,
        };
        let marker = SessionEvent::ToolExecutionTracked {
            key: journal.key.clone(),
            parent: None,
            operation_owner_user_id: owner_user_id,
            at,
        };
        journal
            .service
            .emit_batch(&journal.session, vec![request, marker], None)
            .await?;
        tracing::debug!(operation = %journal.session.to_key_string(), "private tool operation opened");
        Ok(journal)
    }

    pub(crate) async fn finish_operation(&self, succeeded: bool) -> Result<(), SessionError> {
        let turn_id = self.key.turn_id;
        let call_id = self.key.call_id.clone();
        let at = now_ms();
        let event = if succeeded {
            SessionEvent::ToolResult {
                turn_id,
                call_id,
                output: crate::tools::service::ToolOutput {
                    value: serde_json::Value::String(
                        "Operation completed. Output withheld.".into(),
                    ),
                    metadata: Default::default(),
                },
                at,
            }
        } else {
            SessionEvent::ToolError {
                turn_id,
                call_id,
                error: "Operation failed.".into(),
                delivery_unavailable: false,
                at,
            }
        };
        self.service.emit_event(&self.session, event).await?;
        Ok(())
    }

    pub(crate) fn marker(&self, parent: Option<ToolExecutionKey>, at: Timestamp) -> SessionEvent {
        SessionEvent::ToolExecutionTracked {
            key: self.key.clone(),
            parent,
            operation_owner_user_id: None,
            at,
        }
    }

    pub(crate) async fn invoke_registry(
        self,
        registry: &(impl ToolRegistry + ?Sized),
        name: &str,
        input: serde_json::Value,
        validate: impl FnOnce() -> Result<(), ToolError>,
    ) -> Result<Result<serde_json::Value, ToolError>, SessionError> {
        let target = CapabilityId {
            namespace: TOOL_NAMESPACE.into(),
            name: name.to_owned(),
        };
        Self::scope(
            Some(self.clone()),
            Self::invoke(
                Some(self),
                target,
                ToolExecutionInputEvidence::PublicJson(input.clone()),
                None,
                validate,
                async {
                    registry
                        .execute_tool(name, input)
                        .await
                        .map_err(|error| ToolError::Execution {
                            name: name.to_owned(),
                            cause: error.to_string(),
                        })
                },
            ),
        )
        .await
    }

    pub(crate) async fn retain_original(&self, text: &str) -> Option<String> {
        crate::workflow::archive::original::retain(
            self.service.as_ref(),
            &self.session,
            self.key.turn_id,
            &self.key.call_id,
            text,
        )
        .await
    }

    pub(crate) fn current() -> Option<Self> {
        let identity = crate::approval::current_call_identity()?;
        JOURNAL
            .try_with(|journal| {
                (journal.key.turn_id == identity.turn_id && journal.key.call_id == identity.call_id)
                    .then(|| journal.clone())
            })
            .ok()
            .flatten()
    }

    /// Preserve the typed storage failure across the existing ToolService result.
    pub(crate) async fn scope<T>(
        journal: Option<Self>,
        future: impl Future<Output = T>,
    ) -> Result<T, SessionError> {
        let Some(journal) = journal else {
            return Ok(future.await);
        };
        let identity = CallIdentity {
            turn_id: journal.key.turn_id,
            call_id: journal.key.call_id.clone(),
        };
        let fault = journal.fault.clone();
        let value = crate::approval::with_call_identity(
            Some(identity),
            JOURNAL.scope(journal, HANDLER_JOURNAL.scope(None, future)),
        )
        .await;
        let fault = fault
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take();
        match fault {
            Some(error) => Err(error),
            None => Ok(value),
        }
    }

    /// Must run inside the future that owns the actual invocation and settlement.
    pub(crate) async fn invoke<T>(
        journal: Option<Self>,
        target: CapabilityId,
        input: ToolExecutionInputEvidence,
        owner_generation: Option<u64>,
        validate: impl FnOnce() -> Result<(), ToolError>,
        handler: impl Future<Output = Result<T, ToolError>>,
    ) -> Result<T, ToolError> {
        Self::invoke_with_async_validation(
            journal,
            target,
            input,
            owner_generation,
            || std::future::ready(validate()),
            handler,
        )
        .await
    }

    pub(crate) async fn invoke_with_async_validation<
        T,
        V: Future<Output = Result<(), ToolError>>,
    >(
        journal: Option<Self>,
        target: CapabilityId,
        input: ToolExecutionInputEvidence,
        owner_generation: Option<u64>,
        validate: impl FnOnce() -> V,
        handler: impl Future<Output = Result<T, ToolError>>,
    ) -> Result<T, ToolError> {
        let audited_read = journal.as_ref().is_some_and(|j| j.audited_read);
        Self::invoke_typed_with_async_validation(
            journal,
            target,
            input,
            owner_generation,
            validate,
            handler,
            |error| error,
            |result| match result {
                Ok(_) => ToolExecutionSettlement::Succeeded,
                Err(ToolError::Cancelled { .. }) => ToolExecutionSettlement::Cancelled,
                Err(e) if e.is_delivery_unavailable() => ToolExecutionSettlement::OutcomeUnknown,
                Err(_) if audited_read => ToolExecutionSettlement::ReadOnlyFailed,
                Err(_) => ToolExecutionSettlement::Failed,
            },
        )
        .await
    }

    pub(crate) async fn invoke_typed<T, E>(
        journal: Option<Self>,
        target: CapabilityId,
        input: ToolExecutionInputEvidence,
        owner_generation: Option<u64>,
        validate: impl FnOnce() -> Result<(), E>,
        handler: impl Future<Output = Result<T, E>>,
        storage_failure: impl Fn(ToolError) -> E,
        classify: impl FnOnce(&Result<T, E>) -> ToolExecutionSettlement,
    ) -> Result<T, E> {
        Self::invoke_typed_with_async_validation(
            journal,
            target,
            input,
            owner_generation,
            || std::future::ready(validate()),
            handler,
            storage_failure,
            classify,
        )
        .await
    }

    async fn invoke_typed_with_async_validation<T, E, V: Future<Output = Result<(), E>>>(
        journal: Option<Self>,
        target: CapabilityId,
        input: ToolExecutionInputEvidence,
        owner_generation: Option<u64>,
        validate: impl FnOnce() -> V,
        handler: impl Future<Output = Result<T, E>>,
        storage_failure: impl Fn(ToolError) -> E,
        classify: impl FnOnce(&Result<T, E>) -> ToolExecutionSettlement,
    ) -> Result<T, E> {
        let Some(mut journal) = journal else {
            validate().await?;
            return handler.await;
        };
        let attempt_id = Uuid::new_v4();
        let input = if journal.session.is_tool_operation() {
            ToolExecutionInputEvidence::Withheld
        } else {
            input
        };
        let replay = journal
            .replay
            .take()
            .filter(|_| matches!(&input, ToolExecutionInputEvidence::PublicJson(_)));
        #[cfg(feature = "test-helpers")]
        let replay_pilot = replay.is_some();
        let admission = SessionEvent::ToolExecutionAdmitted {
            key: journal.key.clone(),
            attempt: ToolExecutionAttempt {
                attempt_id,
                target: target.clone(),
                input,
                owner_generation,
                replay,
            },
            at: now_ms(),
        };
        match journal
            .commit(admission, &target.name)
            .await
            .map_err(&storage_failure)?
        {
            ToolExecutionCommit::Committed | ToolExecutionCommit::Reconciled => {}
            ToolExecutionCommit::ReplayBlocked => {
                return Err(storage_failure(ToolError::OutcomeUnknown {
                    name: target.name,
                }));
            }
            ToolExecutionCommit::AlreadyRecorded => {
                return Err(storage_failure(journal.fail(
                    SessionError::Other("attempt already admitted".into()),
                    &target.name,
                )));
            }
        }
        #[cfg(feature = "test-helpers")]
        if replay_pilot {
            crate::session::replay_qa::observe("original-admission").await;
        }
        let (result, settlement) = match validate().await.and_then(|()| {
            journal
                .validate_entry_authorization()
                .map_err(&storage_failure)
        }) {
            Err(error) => (
                Err(error),
                ToolExecutionSettlement::AuthorizationRefusedBeforeEntry,
            ),
            Ok(()) => {
                journal.attempt_id = Some(attempt_id);
                let identity = CallIdentity {
                    turn_id: journal.key.turn_id,
                    call_id: journal.key.call_id.clone(),
                };
                let result = crate::approval::with_call_identity(
                    Some(identity),
                    JOURNAL.scope(
                        journal.clone(),
                        HANDLER_JOURNAL.scope(Some(journal.clone()), handler),
                    ),
                )
                .await;
                let settlement = classify(&result);
                (result, settlement)
            }
        };
        let receipt = SessionEvent::ToolExecutionSettled {
            key: journal.key.clone(),
            attempt_id,
            settlement,
            at: now_ms(),
        };
        journal
            .commit(receipt, &target.name)
            .await
            .map_err(storage_failure)?;
        result
    }

    async fn commit(
        &self,
        event: SessionEvent,
        name: &str,
    ) -> Result<ToolExecutionCommit, ToolError> {
        self.service
            .commit_tool_execution(&self.session, event)
            .await
            .map_err(|error| self.fail(error, name))
    }

    fn fail(&self, error: SessionError, name: &str) -> ToolError {
        tracing::error!(session = %self.session.to_key_string(), call_id = %self.key.call_id, %error, "tool execution journal write failed");
        self.fault
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get_or_insert(error);
        ToolError::Execution {
            name: name.to_owned(),
            cause: "tool execution journal write failed".into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::in_process::InProcessActorSessionService;
    use crate::session::store::{migrate_add_session_events, SqliteEventStore};

    #[tokio::test]
    async fn audited_read_failure_allows_fresh_authorized_read() {
        use crate::builtin_tools::file_ops::read::{FileReadArgs, FileReadTool};
        use crate::tools::AlephTool;
        let db = rusqlite::Connection::open_in_memory().unwrap();
        migrate_add_session_events(&db).unwrap();
        let service = Arc::new(InProcessActorSessionService::new(Arc::new(
            SqliteEventStore::new(db),
        )));
        let session = SessionId::main("read-retry");
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ready.txt");
        let descriptor = serde_json::from_value(serde_json::json!({
            "name":"file_read","source":{"type":"builtin"},"revision":1,"schema_version":1,
            "idempotent":true, "description":"read","input_schema":{}
        }))
        .unwrap();
        let mut approvals = 0;
        for ready in [false, true] {
            if ready {
                std::fs::write(&path, "ready").unwrap();
            }
            let key = ToolExecutionKey {
                turn_id: Uuid::new_v4(),
                call_id: "r".into(),
            };
            let journal = ExecutionJournal::new(service.clone(), session.clone(), key.clone())
                .with_canonical_descriptor(&descriptor);
            let input = serde_json::json!({"path": path});
            journal
                .open(SessionEvent::tool_call_requested(
                    key.turn_id,
                    key.call_id,
                    "file_read".into(),
                    input.clone(),
                    None,
                ))
                .await
                .unwrap();
            let result = ExecutionJournal::invoke(
                Some(journal),
                CapabilityId {
                    namespace: TOOL_NAMESPACE.into(),
                    name: "file_read".into(),
                },
                ToolExecutionInputEvidence::PublicJson(input),
                None,
                || {
                    approvals += 1;
                    Ok(())
                },
                async {
                    FileReadTool::new()
                        .call(FileReadArgs {
                            path: path.to_string_lossy().into_owned(),
                            offset: None,
                            limit: None,
                        })
                        .await
                        .map_err(|e| ToolError::Execution {
                            name: "file_read".into(),
                            cause: e.to_string(),
                        })
                },
            )
            .await;
            assert_eq!(result.is_ok(), ready, "{result:?}");
        }
        assert_eq!(approvals, 2);
    }

    #[tokio::test]
    async fn delegation_does_not_exempt_a_sibling_with_unknown_effects() {
        let service = crate::session::in_process::new_test_session_service();
        let key = ToolExecutionKey {
            turn_id: Uuid::new_v4(),
            call_id: "root".into(),
        };
        let root = ExecutionJournal::new(service, SessionId::main("delegation"), key.clone());
        root.open(SessionEvent::tool_call_requested(
            key.turn_id,
            key.call_id,
            "delegate".into(),
            serde_json::Value::Null,
            None,
        ))
        .await
        .unwrap();
        let target = CapabilityId {
            namespace: TOOL_NAMESPACE.into(),
            name: "delegate".into(),
        };
        let mut effects = 0;
        ExecutionJournal::invoke(
            Some(root.clone()),
            target.clone(),
            ToolExecutionInputEvidence::Withheld,
            None,
            || Ok(()),
            async {
                for _ in 0..2 {
                    let result = root
                        .dispatch_child("delegate", async {
                            ExecutionJournal::invoke(
                                ExecutionJournal::current(),
                                target.clone(),
                                ToolExecutionInputEvidence::Withheld,
                                None,
                                || Ok(()),
                                async {
                                    effects += 1;
                                    Err::<(), _>(ToolError::OutcomeUnknown {
                                        name: "delegate".into(),
                                    })
                                },
                            )
                            .await
                        })
                        .await;
                    assert!(matches!(result, Err(ToolError::OutcomeUnknown { .. })));
                }
                Ok(())
            },
        )
        .await
        .unwrap();
        assert_eq!(effects, 1);
    }

    #[tokio::test]
    async fn no_reentry_between_success_and_delivery() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        migrate_add_session_events(&conn).unwrap();
        let service = Arc::new(InProcessActorSessionService::new(Arc::new(
            SqliteEventStore::new(conn),
        )));
        let session = SessionId::main("delivery-barrier");
        let mut entries = 0;
        for n in 0..3 {
            let key = ToolExecutionKey {
                turn_id: Uuid::new_v4(),
                call_id: "c".into(),
            };
            let journal = ExecutionJournal::new(service.clone(), session.clone(), key.clone());
            journal
                .open(SessionEvent::tool_call_requested(
                    key.turn_id,
                    key.call_id.clone(),
                    "fixture".into(),
                    serde_json::Value::Null,
                    None,
                ))
                .await
                .unwrap();
            let result = ExecutionJournal::invoke(
                Some(journal),
                CapabilityId {
                    namespace: TOOL_NAMESPACE.into(),
                    name: "fixture".into(),
                },
                ToolExecutionInputEvidence::Withheld,
                None,
                || Ok(()),
                async {
                    entries += 1;
                    Ok(())
                },
            )
            .await;
            if n == 0 {
                result.unwrap();
                // Success is durable, but the output authority check is still pending.
                let competing = ToolExecutionKey {
                    turn_id: Uuid::new_v4(),
                    call_id: "other".into(),
                };
                let second =
                    ExecutionJournal::new(service.clone(), session.clone(), competing.clone());
                second
                    .open(SessionEvent::tool_call_requested(
                        competing.turn_id,
                        competing.call_id,
                        "fixture".into(),
                        serde_json::Value::Null,
                        None,
                    ))
                    .await
                    .unwrap();
                let blocked = ExecutionJournal::invoke(
                    Some(second),
                    CapabilityId {
                        namespace: TOOL_NAMESPACE.into(),
                        name: "fixture".into(),
                    },
                    ToolExecutionInputEvidence::Withheld,
                    None,
                    || Ok(()),
                    async {
                        entries += 1;
                        Ok(())
                    },
                )
                .await;
                assert!(matches!(blocked, Err(ToolError::OutcomeUnknown { .. })));
                service
                    .emit_batch(
                        &session,
                        vec![SessionEvent::ToolResult {
                            turn_id: key.turn_id,
                            call_id: key.call_id,
                            output: crate::session::events::ToolOutput {
                                value: serde_json::Value::Null,
                                metadata: Default::default(),
                            },
                            at: now_ms(),
                        }],
                        None,
                    )
                    .await
                    .unwrap();
            } else if n == 1 {
                result.unwrap();
                service
                    .emit_batch(
                        &session,
                        vec![SessionEvent::ToolError {
                            turn_id: key.turn_id,
                            call_id: key.call_id,
                            error: "withheld".into(),
                            delivery_unavailable: true,
                            at: now_ms(),
                        }],
                        None,
                    )
                    .await
                    .unwrap();
            } else {
                assert!(matches!(result, Err(ToolError::OutcomeUnknown { .. })));
            }
        }
        assert_eq!(entries, 2);
    }

    #[tokio::test]
    async fn revoke_before_retry() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        migrate_add_session_events(&conn).unwrap();
        let service = Arc::new(InProcessActorSessionService::new(Arc::new(
            SqliteEventStore::new(conn),
        )));
        let session = SessionId::main("retry-authorization");
        let calls = std::sync::atomic::AtomicUsize::new(0);
        for allowed in [true, false] {
            let key = ToolExecutionKey {
                turn_id: Uuid::new_v4(),
                call_id: "c".into(),
            };
            let journal = ExecutionJournal::new(service.clone(), session.clone(), key.clone())
                .with_entry_authorization(move || {
                    if allowed {
                        Ok(())
                    } else {
                        Err(ToolError::PermissionDenied {
                            name: "fixture".into(),
                            reason: "revoked".into(),
                        })
                    }
                });
            journal
                .open(SessionEvent::tool_call_requested(
                    key.turn_id,
                    key.call_id,
                    "fixture".into(),
                    serde_json::Value::Null,
                    None,
                ))
                .await
                .unwrap();
            let outcome = ExecutionJournal::scope(
                Some(journal.clone()),
                ExecutionJournal::invoke(
                    Some(journal),
                    CapabilityId {
                        namespace: TOOL_NAMESPACE.into(),
                        name: "fixture".into(),
                    },
                    ToolExecutionInputEvidence::Withheld,
                    None,
                    || Ok(()),
                    async {
                        calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        Ok(())
                    },
                ),
            )
            .await
            .unwrap();
            if allowed {
                outcome.unwrap();
                service
                    .emit_batch(
                        &session,
                        vec![SessionEvent::ToolResult {
                            turn_id: key.turn_id,
                            call_id: "c".into(),
                            output: crate::session::events::ToolOutput {
                                value: serde_json::Value::Null,
                                metadata: Default::default(),
                            },
                            at: now_ms(),
                        }],
                        None,
                    )
                    .await
                    .unwrap();
            } else {
                assert!(matches!(outcome, Err(ToolError::PermissionDenied { .. })));
            }
        }
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn missing_admission_and_revoked_authorization_both_prevent_handler_entry() {
        assert_refused_before_entry(false).await;
    }

    #[tokio::test]
    async fn live_entry_authorization_retraction_prevents_handler_entry() {
        assert_refused_before_entry(true).await;
    }

    async fn assert_refused_before_entry(retract_entry_authorization: bool) {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        migrate_add_session_events(&conn).unwrap();
        let service = Arc::new(InProcessActorSessionService::new(Arc::new(
            SqliteEventStore::new(conn),
        )));
        let session = SessionId::main("execution-journal-test");
        let key = ToolExecutionKey {
            turn_id: Uuid::new_v4(),
            call_id: "invocation".into(),
        };
        let expose = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let journal = ExecutionJournal::new(service.clone(), session.clone(), key.clone())
            .with_entry_authorization({
                let expose = expose.clone();
                move || {
                    if expose.load(std::sync::atomic::Ordering::SeqCst) {
                        Ok(())
                    } else {
                        Err(ToolError::NotFound {
                            name: "fixture".into(),
                        })
                    }
                }
            });
        let invoke = |validate: Box<dyn FnOnce() -> Result<(), ToolError>>| {
            ExecutionJournal::invoke::<()>(
                Some(journal.clone()),
                CapabilityId {
                    namespace: TOOL_NAMESPACE.into(),
                    name: "fixture".into(),
                },
                ToolExecutionInputEvidence::Withheld,
                Some(3),
                validate,
                async { panic!("refused invocation entered its handler") },
            )
        };

        let missing =
            ExecutionJournal::scope(Some(journal.clone()), invoke(Box::new(|| Ok(())))).await;
        assert!(missing.is_err());
        assert!(service
            .get_events(&session, None, None)
            .await
            .unwrap()
            .is_empty());

        journal
            .open(SessionEvent::ToolCallRequested {
                turn_id: key.turn_id,
                call_id: key.call_id,
                name: "fixture".into(),
                input: serde_json::Value::Null,
                identity: None,
                at: now_ms(),
            })
            .await
            .unwrap();
        let refused = ExecutionJournal::scope(
            Some(journal.clone()),
            invoke(Box::new(|| {
                if retract_entry_authorization {
                    // This gate runs after durable admission and just before entry.
                    expose.store(false, std::sync::atomic::Ordering::SeqCst);
                    Ok(())
                } else {
                    Err(ToolError::PermissionDenied {
                        name: "fixture".into(),
                        reason: "lease revoked".into(),
                    })
                }
            })),
        )
        .await
        .unwrap();
        if retract_entry_authorization {
            assert!(matches!(refused, Err(ToolError::NotFound { .. })));
        } else {
            assert!(matches!(refused, Err(ToolError::PermissionDenied { .. })));
        }
        let events = service.get_events(&session, None, None).await.unwrap();
        let SessionEvent::ToolExecutionAdmitted { attempt, .. } = &events[2].event else {
            panic!("admission must precede the refusal without entering the handler");
        };
        assert_eq!(attempt.input, ToolExecutionInputEvidence::Withheld);
        assert!(
            matches!(&events[3].event, SessionEvent::ToolExecutionSettled {
            attempt_id,
            settlement: ToolExecutionSettlement::AuthorizationRefusedBeforeEntry,
            ..
        } if *attempt_id == attempt.attempt_id)
        );
        assert_eq!(events.len(), 4);
    }
}
