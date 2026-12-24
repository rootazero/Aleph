//! Tests for `AgentHarness::run_turn` — Act phase + tool_use prompt
//! reconstruction (Task 9 / Phase 4b.3).

use crate::sync_primitives::Arc;
use std::future::Future;
use std::pin::Pin;

use async_trait::async_trait;
use tokio::sync::{broadcast, Mutex};

use crate::error::Result as AlephResult;
use crate::harness::tests::harness_ext::AgentHarnessTestExt;
use crate::harness::{AgentHarness, HarnessDeps, NoopHarnessCallback, TurnState};
use crate::providers::adapter::{NativeToolCall, ProviderResponse, RequestPayload};
use crate::providers::message::{ContentBlock, UnifiedMessage};
use crate::providers::AiProvider;
use crate::session::events::{
    now_ms, EventSeq, MessageContent, SessionEvent, SessionEventRecord, ToolOutput, TurnTrigger,
};
use crate::session::service::{SessionError, SessionHandle, SessionId, SessionService};
use crate::tools::descriptor::{
    ReplayPolicy, ToolCallIdentity, ToolDescriptorLookup, SCHEMA_VERSION,
};
use crate::tools::result_processing::RecoveryTools;
use crate::tools::service::{ToolDefinition, ToolError, ToolService};

// -- Mock SessionService -----------------------------------------------------

async fn durable_session() -> Arc<crate::session::InProcessActorSessionService> {
    let service = crate::session::in_process::new_test_session_service();
    service
        .emit_batch(
            &sample_session_id(),
            vec![turn_started_event(), user_message_event("do it")],
            None,
        )
        .await
        .unwrap();
    service
}

#[derive(Default)]
struct MockSessionInner {
    events: Vec<SessionEventRecord>,
    next_seq: EventSeq,
}

struct MockSession {
    inner: Mutex<MockSessionInner>,
}

impl MockSession {
    fn new(initial: Vec<SessionEvent>) -> Arc<Self> {
        // Match the real store: seqs are assigned from 1 (0 = empty head).
        let mut inner = MockSessionInner {
            next_seq: 1,
            ..MockSessionInner::default()
        };
        for event in initial {
            let seq = inner.next_seq;
            inner.next_seq += 1;
            inner.events.push(SessionEventRecord {
                seq,
                event,
                created_at_ms: now_ms(),
            });
        }
        Arc::new(Self {
            inner: Mutex::new(inner),
        })
    }

    async fn snapshot(&self) -> Vec<SessionEventRecord> {
        self.inner.lock().await.events.clone()
    }
}

#[async_trait]
impl SessionService for MockSession {
    async fn attach(&self, id: SessionId) -> Result<SessionHandle, SessionError> {
        let head_seq = self.inner.lock().await.next_seq.saturating_sub(1);
        Ok(SessionHandle { id, head_seq })
    }

    async fn get_events(
        &self,
        _id: &SessionId,
        from: Option<EventSeq>,
        to: Option<EventSeq>,
    ) -> Result<Vec<SessionEventRecord>, SessionError> {
        // Honor the seq range like the real store (`seq >= from && seq <= to`)
        // so range-based production reads (watermark tails) stay testable.
        let from = from.unwrap_or(0);
        let to = to.unwrap_or(EventSeq::MAX);
        Ok(self
            .inner
            .lock()
            .await
            .events
            .iter()
            .filter(|r| r.seq >= from && r.seq <= to)
            .cloned()
            .collect())
    }

    async fn emit_event(
        &self,
        _id: &SessionId,
        event: SessionEvent,
    ) -> Result<EventSeq, SessionError> {
        let mut inner = self.inner.lock().await;
        let seq = inner.next_seq;
        inner.next_seq += 1;
        inner.events.push(SessionEventRecord {
            seq,
            event,
            created_at_ms: now_ms(),
        });
        Ok(seq)
    }

    async fn subscribe(
        &self,
        _id: &SessionId,
    ) -> Result<broadcast::Receiver<SessionEventRecord>, SessionError> {
        let (_tx, rx) = broadcast::channel(1);
        Ok(rx)
    }

    async fn wake(&self, id: &SessionId) -> Result<SessionHandle, SessionError> {
        self.attach(id.clone()).await
    }

    async fn detach(&self, _id: &SessionId) -> Result<(), SessionError> {
        Ok(())
    }
}

// -- Mock ToolService --------------------------------------------------------

/// Records each invocation and returns pre-programmed outcomes in order.
struct ScriptedTools {
    log: Mutex<Vec<(String, serde_json::Value)>>,
    outcomes: Mutex<Vec<Result<ToolOutput, ToolError>>>,
    /// Per-tool delay before resolving, used to verify that the parallel
    /// fast path actually overlaps execution. Sticky across calls; zero
    /// (the default) means resolve immediately.
    exec_delay: std::time::Duration,
    /// Static "every call I see is concurrent-safe" toggle. Used by the
    /// `act_parallel` test to opt into the fast path without changing
    /// global mocks.
    concurrent_safe: bool,
    /// What `recovery_tools()` reports — `ALL` unless a test gates it.
    recovery: RecoveryTools,
    /// When true, `execute_with_cancel_effective` reports the dispatched
    /// input as the post-hook effective input (the real scoped service does
    /// this after hooks); when false it reports `None` (the trait default,
    /// used by every pre-existing test so they stay marker-free).
    capture_effective: bool,
}

impl ScriptedTools {
    fn new(outcomes: Vec<Result<ToolOutput, ToolError>>) -> Arc<Self> {
        Arc::new(Self {
            log: Mutex::new(Vec::new()),
            outcomes: Mutex::new(outcomes),
            exec_delay: std::time::Duration::ZERO,
            concurrent_safe: false,
            recovery: RecoveryTools::ALL,
            capture_effective: false,
        })
    }

    fn new_capturing(outcomes: Vec<Result<ToolOutput, ToolError>>) -> Arc<Self> {
        Arc::new(Self {
            log: Mutex::new(Vec::new()),
            outcomes: Mutex::new(outcomes),
            exec_delay: std::time::Duration::ZERO,
            concurrent_safe: false,
            recovery: RecoveryTools::ALL,
            capture_effective: true,
        })
    }

    fn with_recovery(
        outcomes: Vec<Result<ToolOutput, ToolError>>,
        recovery: RecoveryTools,
    ) -> Arc<Self> {
        Arc::new(Self {
            log: Mutex::new(Vec::new()),
            outcomes: Mutex::new(outcomes),
            exec_delay: std::time::Duration::ZERO,
            concurrent_safe: false,
            recovery,
            capture_effective: false,
        })
    }

    fn new_concurrent(
        outcomes: Vec<Result<ToolOutput, ToolError>>,
        delay: std::time::Duration,
    ) -> Arc<Self> {
        Arc::new(Self {
            log: Mutex::new(Vec::new()),
            outcomes: Mutex::new(outcomes),
            exec_delay: delay,
            concurrent_safe: true,
            recovery: RecoveryTools::ALL,
            capture_effective: false,
        })
    }

    async fn calls(&self) -> Vec<(String, serde_json::Value)> {
        self.log.lock().await.clone()
    }
}

#[async_trait]
impl ToolService for ScriptedTools {
    async fn execute(&self, name: &str, input: serde_json::Value) -> Result<ToolOutput, ToolError> {
        // Log the call BEFORE the delay so concurrent execution shows up as
        // overlapping log entries when multiple calls run in parallel.
        self.log
            .lock()
            .await
            .push((name.to_string(), input.clone()));
        if !self.exec_delay.is_zero() {
            tokio::time::sleep(self.exec_delay).await;
        }
        let mut outcomes = self.outcomes.lock().await;
        if outcomes.is_empty() {
            return Err(ToolError::Other(format!(
                "ScriptedTools ran out of outcomes (called {name})"
            )));
        }
        outcomes.remove(0)
    }

    async fn execute_protected_input(
        &self,
        name: &str,
        input: serde_json::Value,
        _cancel: tokio_util::sync::CancellationToken,
    ) -> Result<ToolOutput, ToolError> {
        self.execute(name, input).await
    }

    async fn execute_with_cancel_effective(
        &self,
        name: &str,
        input: serde_json::Value,
        _cancel: tokio_util::sync::CancellationToken,
    ) -> (Result<ToolOutput, ToolError>, Option<serde_json::Value>) {
        let result = self.execute(name, input.clone()).await;
        let effective = if self.capture_effective {
            Some(input)
        } else {
            None
        };
        (result, effective)
    }

    async fn list(&self) -> Vec<ToolDefinition> {
        Vec::new()
    }

    async fn describe(&self, _name: &str) -> Option<ToolDefinition> {
        None
    }

    fn metadata_schema(&self) -> std::sync::Arc<[crate::tool_metadata::ToolDefinition]> {
        std::sync::Arc::from([])
    }

    fn recovery_tools(&self) -> RecoveryTools {
        self.recovery
    }

    async fn call_concurrency_claim(
        &self,
        _name: &str,
        _input: &serde_json::Value,
    ) -> crate::tools::concurrency::ConcurrencyClaim {
        if self.concurrent_safe {
            crate::tools::concurrency::ConcurrencyClaim::Shared
        } else {
            crate::tools::concurrency::ConcurrencyClaim::global()
        }
    }
}

// -- Mock AiProvider with capture -------------------------------------------

/// Returns a fixed response; records the messages from each request so tests
/// can assert on prompt reconstruction.
struct CapturingProvider {
    response: ProviderResponse,
    captured: Mutex<Vec<Vec<UnifiedMessage>>>,
}

impl CapturingProvider {
    fn new(response: ProviderResponse) -> Arc<Self> {
        Arc::new(Self {
            response,
            captured: Mutex::new(Vec::new()),
        })
    }

    fn text_only(text: &str) -> Arc<Self> {
        Self::new(ProviderResponse::text_only(text.to_string()))
    }

    fn with_tool_calls(text: &str, calls: Vec<NativeToolCall>) -> Arc<Self> {
        Self::new(ProviderResponse {
            text: Some(text.to_string()),
            tool_calls: calls,
            ..Default::default()
        })
    }

    async fn last_request_messages(&self) -> Option<Vec<UnifiedMessage>> {
        self.captured.lock().await.last().cloned()
    }
}

impl AiProvider for CapturingProvider {
    fn process<'a>(
        &'a self,
        payload: RequestPayload<'a>,
    ) -> Pin<Box<dyn Future<Output = AlephResult<ProviderResponse>> + Send + 'a>> {
        let captured: Vec<UnifiedMessage> = payload.messages.to_vec();
        let response = self.response.clone();
        Box::pin(async move {
            self.captured.lock().await.push(captured);
            Ok(response)
        })
    }

    fn name(&self) -> &str {
        "capturing"
    }

    fn color(&self) -> &str {
        "#000000"
    }
}

// -- Helpers -----------------------------------------------------------------

fn sample_session_id() -> SessionId {
    SessionId::main("test")
}

fn ok_output(value: serde_json::Value) -> ToolOutput {
    ToolOutput {
        value,
        metadata: Default::default(),
    }
}

fn user_message_event(text: &str) -> SessionEvent {
    SessionEvent::UserMessage {
        turn_id: uuid::Uuid::new_v4(),
        content: MessageContent {
            text: text.to_string(),
            blocks: Vec::new(),
            thinking: None,
            thinking_signature: None,
        },
        at: now_ms(),
        synthetic: false,
        author_user_id: None,
    }
}

fn turn_started_event() -> SessionEvent {
    SessionEvent::TurnStarted {
        turn_id: uuid::Uuid::new_v4(),
        trigger: TurnTrigger::UserMessage,
        at: now_ms(),
    }
}

// -- Tests -------------------------------------------------------------------

struct StaticToolDescriptorLookup;

impl ToolDescriptorLookup for StaticToolDescriptorLookup {
    fn tool_call_identity(&self, name: &str) -> Option<ToolCallIdentity> {
        (name == "read_file").then_some(ToolCallIdentity {
            schema_version: SCHEMA_VERSION,
            revision: 7,
            replay_policy: ReplayPolicy::Safe,
            replay_contract_fingerprint: None,
        })
    }
}

#[tokio::test]
async fn act_executes_tools_sequentially() {
    let tool_calls = vec![
        NativeToolCall {
            thought_signature: None,
            id: "c1".into(),
            name: "read_file".into(),
            arguments: serde_json::json!({"path": "a.txt"}),
        },
        NativeToolCall {
            thought_signature: None,
            id: "c2".into(),
            name: "read_file".into(),
            arguments: serde_json::json!({"path": "b.txt"}),
        },
    ];

    let session = MockSession::new(vec![turn_started_event(), user_message_event("do it")]);
    let tools = ScriptedTools::new(vec![
        Ok(ok_output(serde_json::json!({"content": "A"}))),
        Ok(ok_output(serde_json::json!({"content": "B"}))),
    ]);

    let deps = HarnessDeps {
        tool_descriptor_lookup: Some(Arc::new(StaticToolDescriptorLookup)),
        session: session.clone(),
        tools: tools.clone(),
        llm: CapturingProvider::with_tool_calls("calling…", tool_calls),
        robustness_profile: crate::verification::ModelRobustnessProfile::conservative(),
        verifier_chain: None,
        context_budget: None,
        context_compactor: None,
        context_fabric: None,
        trace_sink: None,
        system_prompt: None,
        system_prompt_parts: None,
        recall_context: None,
        guardrails: None,
        max_iterations: None,
        power: None,
        stall_config: None,
        consecutive_failure_cap: None,
        turn_timeout: None,
        turn_budget: None,
        result_store: None,
        session_epoch_registrar: None,
        tool_signal_sink: std::sync::Arc::new(crate::memory::tool_signal_sink::NoopToolSignalSink),
        in_flight_tool_calls: None,
        parallel_tool_concurrency: None,
    };
    let harness = AgentHarness::new(deps);

    let state = harness
        .run_turn(&sample_session_id(), &mut NoopHarnessCallback)
        .await
        .expect("run_turn should succeed");

    assert_eq!(state, TurnState::Continue);

    // Execution log has both calls, in order.
    let log = tools.calls().await;
    assert_eq!(log.len(), 2);
    assert_eq!(log[0].0, "read_file");
    assert_eq!(log[0].1, serde_json::json!({"path": "a.txt"}));
    assert_eq!(log[1].0, "read_file");
    assert_eq!(log[1].1, serde_json::json!({"path": "b.txt"}));

    // Events: Assistant + 2×(ToolCallRequested, ToolResult).
    let events = session.snapshot().await;
    let requested = events
        .iter()
        .filter(|r| matches!(r.event, SessionEvent::ToolCallRequested { .. }))
        .count();
    let results = events
        .iter()
        .filter(|r| matches!(r.event, SessionEvent::ToolResult { .. }))
        .count();
    let errors = events
        .iter()
        .filter(|r| matches!(r.event, SessionEvent::ToolError { .. }))
        .count();
    assert_eq!(requested, 2, "one ToolCallRequested per call");
    assert_eq!(results, 2, "one ToolResult per successful call");
    assert_eq!(errors, 0, "no ToolError on success path");
    let identities: Vec<_> = events
        .iter()
        .filter_map(|record| match &record.event {
            SessionEvent::ToolCallRequested { identity, .. } => identity.as_ref(),
            _ => None,
        })
        .collect();
    assert_eq!(identities.len(), 2, "serial requests must carry identity");
    assert!(identities.iter().all(|identity| {
        identity.schema_version == SCHEMA_VERSION
            && identity.revision == 7
            && identity.replay_policy == ReplayPolicy::Safe
    }));
}

fn capturing_deps(
    session: std::sync::Arc<MockSession>,
    tools: std::sync::Arc<ScriptedTools>,
    tool_calls: Vec<NativeToolCall>,
) -> HarnessDeps {
    HarnessDeps {
        tool_descriptor_lookup: Some(Arc::new(StaticToolDescriptorLookup)),
        session,
        tools,
        llm: CapturingProvider::with_tool_calls("calling…", tool_calls),
        robustness_profile: crate::verification::ModelRobustnessProfile::conservative(),
        verifier_chain: None,
        context_budget: None,
        context_compactor: None,
        context_fabric: None,
        trace_sink: None,
        system_prompt: None,
        system_prompt_parts: None,
        recall_context: None,
        guardrails: None,
        max_iterations: None,
        power: None,
        stall_config: None,
        consecutive_failure_cap: None,
        turn_timeout: None,
        turn_budget: None,
        result_store: None,
        session_epoch_registrar: None,
        tool_signal_sink: std::sync::Arc::new(crate::memory::tool_signal_sink::NoopToolSignalSink),
        in_flight_tool_calls: None,
        parallel_tool_concurrency: None,
    }
}

#[tokio::test]
async fn directory_transition_runs_only_a_reissued_write_in_the_new_root() {
    use crate::tools::directory_transition::{self, DirectoryTurn};
    struct DirectoryTools;
    #[async_trait]
    impl ToolService for DirectoryTools {
        async fn execute(
            &self,
            name: &str,
            input: serde_json::Value,
        ) -> Result<ToolOutput, ToolError> {
            match name {
                "project_manage" => {
                    let id = crate::approval::current_call_identity().unwrap();
                    directory_transition::switch(
                        &sample_session_id().to_key_string(),
                        &id,
                        input["path"].as_str().unwrap(),
                    )
                    .await
                    .unwrap();
                }
                "write" => {
                    use std::io::Write;
                    let root = crate::projects::current_project_root().unwrap();
                    let mut file = std::fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(root.join("written"))
                        .unwrap();
                    file.write_all(b"1").unwrap();
                }
                _ => panic!("unexpected tool"),
            }
            Ok(ok_output(serde_json::json!({"ok":true})))
        }
        async fn list(&self) -> Vec<ToolDefinition> {
            Vec::new()
        }
        async fn describe(&self, _: &str) -> Option<ToolDefinition> {
            None
        }
        fn metadata_schema(&self) -> Arc<[crate::tool_metadata::ToolDefinition]> {
            Arc::from([])
        }
    }
    let old = tempfile::tempdir().unwrap();
    let new = tempfile::tempdir().unwrap();
    let input = format!("switch to `{}` and write", new.path().display());
    let session = MockSession::new(vec![turn_started_event(), user_message_event(&input)]);
    let old_file = old.path().join("written");
    let turn = DirectoryTurn::new(
        sample_session_id().to_key_string(),
        input,
        move |path| async move {
            assert!(!old_file.exists());
            Ok(crate::projects::RunDirectory {
                revision: 2,
                selection: crate::projects::SelectedDirectory {
                    cwd: path.clone().into(),
                    project_root: path.into(),
                },
            })
        },
    );
    let call = |id: &str, name: &str| NativeToolCall {
        thought_signature: None,
        id: id.into(),
        name: name.into(),
        arguments: serde_json::json!({"action":"switch_directory", "path":new.path()}),
    };
    let harness = |calls| {
        let mut deps = capturing_deps(session.clone(), ScriptedTools::new(vec![]), calls);
        deps.tools = Arc::new(DirectoryTools);
        AgentHarness::new(deps)
    };
    let a = harness(vec![
        call("1", "write"),
        call("2", "project_manage"),
        call("3", "write"),
    ]);
    let id = sample_session_id();
    let first = crate::projects::with_project_root(
        Some(old.path().into()),
        directory_transition::scope(
            Some(turn.clone()),
            a.run_turn(&id, &mut NoopHarnessCallback),
        ),
    )
    .await
    .unwrap();
    assert_eq!(first, TurnState::Done);
    assert!(!old.path().join("written").exists());
    assert!(!new.path().join("written").exists());
    let selected = turn.take().unwrap().directory;
    let b = harness(vec![call("4", "write")]);
    let second = crate::projects::with_run_directory(
        Some(selected.selection.cwd.clone()),
        Some(selected),
        b.run_turn(&id, &mut NoopHarnessCallback),
    )
    .await
    .unwrap();
    assert_eq!(second, TurnState::Continue);
    assert!(!old.path().join("written").exists());
    assert_eq!(std::fs::read(new.path().join("written")).unwrap(), b"1");
    assert_eq!(
        session
            .snapshot()
            .await
            .iter()
            .filter(|event| matches!(event.event, SessionEvent::UserMessage { .. }))
            .count(),
        1
    );
    assert!(turn.take().is_none());
}

#[tokio::test]
async fn directory_transition_unconfirmed_switch_closes_siblings_without_dispatch() {
    let calls = ["write", "project_manage", "write"]
        .into_iter()
        .enumerate()
        .map(|(index, name)| NativeToolCall {
            thought_signature: None,
            id: format!("call-{index}"),
            name: name.into(),
            arguments: serde_json::json!({"action":"switch_directory", "path":"/B"}),
        })
        .collect();
    let session = MockSession::new(vec![turn_started_event(), user_message_event("write")]);
    // A tool response claiming success is not evidence of a directory commit.
    let tools = ScriptedTools::new_concurrent(
        vec![Ok(ok_output(serde_json::json!({"switched":true})))],
        std::time::Duration::ZERO,
    );
    let mut deps = capturing_deps(session.clone(), tools.clone(), calls);
    deps.parallel_tool_concurrency = Some(3);
    let result = AgentHarness::new(deps)
        .run_turn(&sample_session_id(), &mut NoopHarnessCallback)
        .await;
    assert!(result.is_err());
    let log = tools.calls().await;
    assert_eq!(log.len(), 1);
    assert_eq!(log[0].0, "project_manage");
    let events = session.snapshot().await;
    for expected in ["call-0", "call-2"] {
        assert!(events.iter().any(|record| matches!(&record.event, SessionEvent::ToolError {call_id, error, ..} if call_id == expected && error.contains("not executed"))));
    }
}

#[tokio::test]
async fn fixed_jsonl_calls_project_before_trace_and_replay() {
    use serde_json::json;

    assert_protected_shell_history([
        json!({"process_action":"write_stdin", "process_id":19, "record":"WRITE_CANARY"}),
        json!({"process_action":"write_stdin", "process_id":19, "record":"DENIED_CANARY"}),
        json!({"process_action":"close_stdin", "process_id":19, "record":"MALFORMED_CANARY"}),
    ])
    .await;
}

#[tokio::test]
async fn bash_interaction_projects_before_trace_and_replay() {
    use serde_json::json;

    assert_protected_shell_history([
        json!({"process_action":"write_stdin", "process_id":19, "prompt_id":"b".repeat(32), "answer":{"line":"ANSWER_CANARY"}}),
        json!({"native_action":"github_login", "host":"github.com", "account":"LOGIN_CANARY"}),
        json!({"cmd":"echo MALFORMED_CANARY | sudo -S id"}),
    ]).await;
}

async fn assert_protected_shell_history(inputs: [serde_json::Value; 3]) {
    use serde_json::json;
    let calls = inputs
        .iter()
        .enumerate()
        .map(|(index, arguments)| NativeToolCall {
            id: format!("jsonl-{index}"),
            name: "bash".into(),
            arguments: arguments.clone(),
            thought_signature: None,
        })
        .collect();
    let session = MockSession::new(vec![turn_started_event(), user_message_event("inspect")]);
    let tools = ScriptedTools::new_capturing(vec![
        Ok(ok_output(json!({"status":"written"}))),
        Err(ToolError::PermissionDenied {
            name: "bash".into(),
            reason: "fixed JSONL effect refused".into(),
        }),
        Err(ToolError::ValidationFailed {
            name: "bash".into(),
            cause: "invalid arguments for the fixed JSONL profile".into(),
        }),
    ]);
    let (sink, traced) = super::stability::RecordingTraceSink::new();
    let mut deps = capturing_deps(session.clone(), tools.clone(), calls);
    deps.trace_sink = Some(sink as Arc<dyn crate::harness::TraceSink>);
    let _ = AgentHarness::new(deps)
        .run_turn(&sample_session_id(), &mut NoopHarnessCallback)
        .await
        .unwrap();
    let delivered: Vec<_> = tools
        .calls()
        .await
        .into_iter()
        .map(|(_, input)| input)
        .collect();
    assert_eq!(delivered, inputs);

    let events = session.snapshot().await;
    let requests: Vec<_> = events
        .iter()
        .filter_map(|row| match &row.event {
            SessionEvent::ToolCallRequested {
                call_id,
                input,
                identity,
                ..
            } => {
                assert!(identity.is_none());
                assert_eq!(input["redacted"], true);
                Some(call_id.as_str())
            }
            SessionEvent::ToolCallEffectiveInput { .. } => panic!("unexpected replayable input"),
            _ => None,
        })
        .collect();
    assert_eq!(requests, ["jsonl-0", "jsonl-1", "jsonl-2"]);
    assert!(!format!("{events:?}").contains("CANARY"));
    assert!(!format!("{:?}", traced.lock().unwrap()).contains("CANARY"));

    let provider = CapturingProvider::text_only("complete");
    let mut deps = capturing_deps(session, tools, Vec::new());
    deps.llm = provider.clone();
    let _ = AgentHarness::new(deps)
        .run_turn(&sample_session_id(), &mut NoopHarnessCallback)
        .await
        .unwrap();
    let prompt = format!("{:?}", provider.last_request_messages().await.unwrap());
    assert!(!prompt.contains("CANARY"));
    assert!(prompt.contains("jsonl-0"));
}

#[tokio::test]
async fn act_emits_effective_input_marker_when_tool_reports_one() {
    // Task #4: when the tool service reports the post-hook effective input,
    // the harness durably persists a `ToolCallEffectiveInput` marker for the
    // call (the value that actually crossed the dispatch line).
    let tool_calls = vec![NativeToolCall {
        thought_signature: None,
        id: "c1".into(),
        name: "read_file".into(),
        arguments: serde_json::json!({ "path": "a.txt" }),
    }];
    let session = MockSession::new(vec![turn_started_event(), user_message_event("do it")]);
    let tools = ScriptedTools::new_capturing(vec![Ok(ok_output(serde_json::json!({
        "content": "A"
    })))]);

    let harness = AgentHarness::new(capturing_deps(session.clone(), tools.clone(), tool_calls));
    let _state = harness
        .run_turn(&sample_session_id(), &mut NoopHarnessCallback)
        .await
        .expect("run_turn should succeed");

    let events = session.snapshot().await;
    let markers: Vec<_> = events
        .iter()
        .filter_map(|r| match &r.event {
            SessionEvent::ToolCallEffectiveInput { call_id, input, .. } => {
                Some((call_id.clone(), input.clone()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        markers.len(),
        1,
        "exactly one marker for the one executed call"
    );
    assert_eq!(markers[0].0, "c1");
    assert_eq!(markers[0].1, serde_json::json!({ "path": "a.txt" }));
}

#[tokio::test]
async fn act_emits_no_effective_input_marker_when_tool_reports_none() {
    // The trait default is fail-closed `None`: a tool that does not report an
    // effective input (e.g. any non-Scoped service, or a blocked/guardrailed
    // call) must not produce a marker, and the harness must not fabricate one
    // from the pre-dispatch input.
    let tool_calls = vec![NativeToolCall {
        thought_signature: None,
        id: "c1".into(),
        name: "read_file".into(),
        arguments: serde_json::json!({ "path": "a.txt" }),
    }];
    let session = MockSession::new(vec![turn_started_event(), user_message_event("do it")]);
    let tools = ScriptedTools::new(vec![Ok(ok_output(serde_json::json!({ "content": "A" })))]);

    let harness = AgentHarness::new(capturing_deps(session.clone(), tools.clone(), tool_calls));
    let _state = harness
        .run_turn(&sample_session_id(), &mut NoopHarnessCallback)
        .await
        .expect("run_turn should succeed");

    let events = session.snapshot().await;
    let markers = events
        .iter()
        .filter(|r| matches!(r.event, SessionEvent::ToolCallEffectiveInput { .. }))
        .count();
    assert_eq!(
        markers, 0,
        "a tool reporting no effective input emits no marker"
    );
}

#[tokio::test]
async fn act_tool_failure_returns_harness_tool_error() {
    let tool_calls = vec![NativeToolCall {
        thought_signature: None,
        id: "c1".into(),
        name: "read_file".into(),
        arguments: serde_json::json!({"path": "missing.txt"}),
    }];

    let session = MockSession::new(vec![turn_started_event(), user_message_event("do it")]);
    let tools = ScriptedTools::new(vec![Err(ToolError::Execution {
        name: "read_file".into(),
        cause: "boom".into(),
    })]);

    let deps = HarnessDeps {
        tool_descriptor_lookup: None,
        session: session.clone(),
        tools,
        llm: CapturingProvider::with_tool_calls("calling…", tool_calls),
        robustness_profile: crate::verification::ModelRobustnessProfile::conservative(),
        verifier_chain: None,
        context_budget: None,
        context_compactor: None,
        context_fabric: None,
        trace_sink: None,
        system_prompt: None,
        system_prompt_parts: None,
        recall_context: None,
        guardrails: None,
        max_iterations: None,
        power: None,
        stall_config: None,
        consecutive_failure_cap: None,
        turn_timeout: None,
        turn_budget: None,
        result_store: None,
        session_epoch_registrar: None,
        tool_signal_sink: std::sync::Arc::new(crate::memory::tool_signal_sink::NoopToolSignalSink),
        in_flight_tool_calls: None,
        parallel_tool_concurrency: None,
    };
    let harness = AgentHarness::new(deps);

    // After Task 2: tool failures are rescued back to the model as
    // tool_result(is_error=true). run_turn must return Ok, not Err.
    let state = harness
        .run_turn(&sample_session_id(), &mut NoopHarnessCallback)
        .await
        .expect("run_turn must succeed even on tool error");
    assert_eq!(
        state,
        TurnState::Continue,
        "tool failure → Continue, not Done"
    );

    let events = session.snapshot().await;
    let has_tool_error = events
        .iter()
        .any(|r| matches!(r.event, SessionEvent::ToolError { .. }));
    assert!(has_tool_error, "a ToolError event must have been emitted");
}

/// The error carries facts without prescribing a recovery strategy.
#[tokio::test]
async fn no_forced_recovery_order() {
    let tool_calls = vec![NativeToolCall {
        thought_signature: None,
        id: "c1".into(),
        name: "web_fetch".into(),
        arguments: serde_json::json!({"url": "https://reuters.com/x"}),
    }];

    let session = MockSession::new(vec![turn_started_event(), user_message_event("fetch")]);
    let tools = ScriptedTools::new(vec![Err(ToolError::Execution {
        name: "web_fetch".into(),
        // 401 will classify as Unauthorized; the registry should
        // suggest alternate sources via search / autocli.
        cause: "HTTP 401 Unauthorized from reuters.com".into(),
    })]);

    let deps = HarnessDeps {
        tool_descriptor_lookup: None,
        session: session.clone(),
        tools,
        llm: CapturingProvider::with_tool_calls("fetching…", tool_calls),
        robustness_profile: crate::verification::ModelRobustnessProfile::conservative(),
        verifier_chain: None,
        context_budget: None,
        context_compactor: None,
        context_fabric: None,
        trace_sink: None,
        system_prompt: None,
        system_prompt_parts: None,
        recall_context: None,
        guardrails: None,
        max_iterations: None,
        power: None,
        stall_config: None,
        consecutive_failure_cap: None,
        turn_timeout: None,
        turn_budget: None,
        result_store: None,
        session_epoch_registrar: None,
        tool_signal_sink: std::sync::Arc::new(crate::memory::tool_signal_sink::NoopToolSignalSink),
        in_flight_tool_calls: None,
        parallel_tool_concurrency: None,
    };
    let harness = AgentHarness::new(deps);

    let state = harness
        .run_turn(&sample_session_id(), &mut NoopHarnessCallback)
        .await
        .expect("run_turn ok");
    assert_eq!(
        state,
        TurnState::Continue,
        "tool failure must keep the loop alive so the model can decide how to recover"
    );

    let events = session.snapshot().await;
    let recorded = events
        .iter()
        .find_map(|r| match &r.event {
            SessionEvent::ToolError { error, .. } => Some(error.clone()),
            _ => None,
        })
        .expect("a ToolError event must have been emitted");

    // Original cause survives intact (don't lose information when
    // appending the hint).
    assert!(
        recorded.contains("401"),
        "original 401 must survive in the recorded error: {recorded}"
    );
    // Structured kind label.
    assert!(
        recorded.contains("kind=unauthorized"),
        "kind label must match classifier: {recorded}"
    );
    // Tool name explicit (so the model doesn't have to correlate
    // call_id ↔ tool_name from earlier events).
    assert!(
        recorded.contains("tool=web_fetch"),
        "tool name must appear in hint: {recorded}"
    );
    assert!(!recorded.contains("switch="));
    assert!(!recorded.contains("ladder_must_be_climbed_before_fail"));
    assert!(recorded.contains("retryable=false"));
}

/// Seed a session with a prior completed tool turn, then assert that the
/// next Think pass reconstructs the assistant tool_use message and the
/// tool_result with the real tool name.
#[tokio::test]
async fn think_rebuilds_tool_use_turn_in_prompt() {
    let turn_id = uuid::Uuid::new_v4();

    // A prior tool_use round: user → assistant(tool_use) → requested → result.
    let assistant_blocks = vec![serde_json::json!({
        "type": "tool_use",
        "id": "c1",
        "name": "read_file",
        "input": {"path": "a.txt"},
    })];

    let initial = vec![
        SessionEvent::TurnStarted {
            turn_id,
            trigger: TurnTrigger::UserMessage,
            at: now_ms(),
        },
        SessionEvent::UserMessage {
            turn_id,
            content: MessageContent {
                text: "read a.txt".into(),
                blocks: Vec::new(),
                thinking: None,
                thinking_signature: None,
            },
            at: now_ms(),
            synthetic: false,
            author_user_id: None,
        },
        SessionEvent::AssistantMessage {
            turn_id,
            content: MessageContent {
                text: "calling…".into(),
                blocks: assistant_blocks,
                thinking: None,
                thinking_signature: None,
            },
            usage: None,
            at: now_ms(),
            model: None,
            model_provider: None,
            model_generation: None,
        },
        SessionEvent::ToolCallRequested {
            identity: None,
            turn_id,
            call_id: "c1".into(),
            name: "read_file".into(),
            input: serde_json::json!({"path": "a.txt"}),
            at: now_ms(),
        },
        SessionEvent::ToolResult {
            turn_id,
            call_id: "c1".into(),
            output: ok_output(serde_json::json!({"content": "hello"})),
            at: now_ms(),
        },
    ];

    let session = MockSession::new(initial);
    let provider = CapturingProvider::text_only("done");

    let deps = HarnessDeps {
        tool_descriptor_lookup: None,
        session: session.clone(),
        tools: Arc::new(ScriptedToolsNever),
        llm: provider.clone(),
        robustness_profile: crate::verification::ModelRobustnessProfile::conservative(),
        verifier_chain: None,
        context_budget: None,
        context_compactor: None,
        context_fabric: None,
        trace_sink: None,
        system_prompt: None,
        system_prompt_parts: None,
        recall_context: None,
        guardrails: None,
        max_iterations: None,
        power: None,
        stall_config: None,
        consecutive_failure_cap: None,
        turn_timeout: None,
        turn_budget: None,
        result_store: None,
        session_epoch_registrar: None,
        tool_signal_sink: std::sync::Arc::new(crate::memory::tool_signal_sink::NoopToolSignalSink),
        in_flight_tool_calls: None,
        parallel_tool_concurrency: None,
    };
    let harness = AgentHarness::new(deps);

    let state = harness
        .run_turn(&sample_session_id(), &mut NoopHarnessCallback)
        .await
        .expect("run_turn should succeed");
    assert_eq!(state, TurnState::Done);

    let captured = provider
        .last_request_messages()
        .await
        .expect("provider should have captured one request");

    // Locate the assistant turn, then the tool_result immediately after.
    let mut saw_assistant_tool_use = false;
    let mut saw_named_tool_result = false;
    let mut i = 0;
    while i < captured.len() {
        if let UnifiedMessage::Assistant { content } = &captured[i] {
            let has_tool_use = content.iter().any(|b| {
                matches!(
                    b,
                    ContentBlock::ToolCall { id, name, .. }
                        if id == "c1" && name == "read_file"
                )
            });
            if has_tool_use {
                saw_assistant_tool_use = true;
                // Next message should be the tool_result with resolved name.
                if let Some(UnifiedMessage::ToolResult {
                    tool_call_id,
                    tool_name,
                    ..
                }) = captured.get(i + 1)
                {
                    if tool_call_id == "c1" && tool_name == "read_file" {
                        saw_named_tool_result = true;
                    }
                }
            }
        }
        i += 1;
    }

    assert!(
        saw_assistant_tool_use,
        "captured prompt must reconstruct assistant tool_use block; got: {captured:#?}"
    );
    assert!(
        saw_named_tool_result,
        "tool_result must carry the real tool name (not \"unknown\"); got: {captured:#?}"
    );
}

// Never-invoked tool service for tests where the LLM returns no tool_calls.
struct ScriptedToolsNever;

#[async_trait]
impl ToolService for ScriptedToolsNever {
    async fn execute(
        &self,
        name: &str,
        _input: serde_json::Value,
    ) -> Result<ToolOutput, ToolError> {
        panic!("tool {name} must not be invoked in this test")
    }

    async fn list(&self) -> Vec<ToolDefinition> {
        Vec::new()
    }

    async fn describe(&self, _name: &str) -> Option<ToolDefinition> {
        None
    }

    fn metadata_schema(&self) -> std::sync::Arc<[crate::tool_metadata::ToolDefinition]> {
        std::sync::Arc::from([])
    }
}

// -- Tool deliverable persistence -------------------------------------------

/// Wraps a `MockSession` but fails ONLY when the emitted event is
/// `SessionEvent::ToolError`. All other emits succeed as normal.
struct ToolErrorFailingSession {
    inner: Arc<MockSession>,
}

#[async_trait]
impl SessionService for ToolErrorFailingSession {
    async fn attach(&self, id: SessionId) -> Result<SessionHandle, SessionError> {
        self.inner.attach(id).await
    }

    async fn get_events(
        &self,
        id: &SessionId,
        from: Option<EventSeq>,
        to: Option<EventSeq>,
    ) -> Result<Vec<SessionEventRecord>, SessionError> {
        self.inner.get_events(id, from, to).await
    }

    async fn emit_event(
        &self,
        id: &SessionId,
        event: SessionEvent,
    ) -> Result<EventSeq, SessionError> {
        if matches!(event, SessionEvent::ToolError { .. }) {
            return Err(SessionError::Storage(
                "simulated storage failure on ToolError".into(),
            ));
        }
        self.inner.emit_event(id, event).await
    }

    async fn subscribe(
        &self,
        id: &SessionId,
    ) -> Result<broadcast::Receiver<SessionEventRecord>, SessionError> {
        self.inner.subscribe(id).await
    }

    async fn wake(&self, id: &SessionId) -> Result<SessionHandle, SessionError> {
        self.inner.wake(id).await
    }

    async fn detach(&self, id: &SessionId) -> Result<(), SessionError> {
        self.inner.detach(id).await
    }
}

#[tokio::test]
async fn act_stops_when_a_tool_error_cannot_be_persisted() {
    let tool_calls = vec![NativeToolCall {
        thought_signature: None,
        id: "c1".into(),
        name: "read_file".into(),
        arguments: serde_json::json!({"path": "boom.txt"}),
    }];

    let inner = MockSession::new(vec![turn_started_event(), user_message_event("do it")]);
    let session = Arc::new(ToolErrorFailingSession {
        inner: inner.clone(),
    });
    let tools = ScriptedTools::new(vec![Err(ToolError::Execution {
        name: "read_file".into(),
        cause: "nope".into(),
    })]);

    let deps = HarnessDeps {
        tool_descriptor_lookup: None,
        session,
        tools,
        llm: CapturingProvider::with_tool_calls("calling…", tool_calls),
        robustness_profile: crate::verification::ModelRobustnessProfile::conservative(),
        verifier_chain: None,
        context_budget: None,
        context_compactor: None,
        context_fabric: None,
        trace_sink: None,
        system_prompt: None,
        system_prompt_parts: None,
        recall_context: None,
        guardrails: None,
        max_iterations: None,
        power: None,
        stall_config: None,
        consecutive_failure_cap: None,
        turn_timeout: None,
        turn_budget: None,
        result_store: None,
        session_epoch_registrar: None,
        tool_signal_sink: std::sync::Arc::new(crate::memory::tool_signal_sink::NoopToolSignalSink),
        in_flight_tool_calls: None,
        parallel_tool_concurrency: None,
    };
    let harness = AgentHarness::new(deps);

    let error = harness
        .run_turn(&sample_session_id(), &mut NoopHarnessCallback)
        .await
        .expect_err("a missing tool deliverable must stop the model turn");
    assert!(error
        .to_string()
        .contains("simulated storage failure on ToolError"));
}

// -- Round-trip test for Fix 3: writer/reader agreement ----------------------

/// Guards against drift between `tool_use_blocks` (writer in `Think`) and
/// `parse_tool_use_block` (reader in `build_prompt`): renaming a JSON field
/// on only one side would break the tool_use continuity across turns.
#[test]
fn tool_use_blocks_round_trip_through_parse_tool_use_block() {
    use crate::harness::agent::prompt::parse_tool_use_block;
    use crate::harness::agent::tool_use_blocks;

    let calls = vec![
        NativeToolCall {
            id: "c1".into(),
            name: "read_file".into(),
            arguments: serde_json::json!({"path": "/a"}),
            thought_signature: None,
        },
        NativeToolCall {
            id: "c2".into(),
            name: "bash".into(),
            arguments: serde_json::json!({"cmd": "ls"}),
            thought_signature: None,
        },
        // A Gemini 3 call carrying a thoughtSignature — it must survive the
        // writer/reader round-trip so it can be replayed on later turns.
        NativeToolCall {
            id: "c3".into(),
            name: "search".into(),
            arguments: serde_json::json!({"q": "rust"}),
            thought_signature: Some("sig_xyz_base64".into()),
        },
    ];

    let blocks = tool_use_blocks(&calls);
    assert_eq!(blocks.len(), calls.len(), "one block per call");

    for (i, block) in blocks.iter().enumerate() {
        let parsed = parse_tool_use_block(block)
            .unwrap_or_else(|| panic!("parse_tool_use_block rejected block {i}: {block}"));
        match parsed {
            ContentBlock::ToolCall {
                id,
                name,
                arguments,
                thought_signature,
            } => {
                assert_eq!(id, calls[i].id, "id must round-trip for block {i}");
                assert_eq!(name, calls[i].name, "name must round-trip for block {i}");
                assert_eq!(
                    arguments, calls[i].arguments,
                    "arguments must round-trip for block {i}"
                );
                assert_eq!(
                    thought_signature, calls[i].thought_signature,
                    "thought_signature must round-trip for block {i}"
                );
            }
            other => panic!("expected ContentBlock::ToolCall, got {other:?}"),
        }
    }
}

// =============================================================================
// MED-2 — a retryable tool error is traced with `retryable: true`, not the
// hardcoded `false` that previously discarded `ToolError::is_retryable()`.
// =============================================================================
#[tokio::test]
async fn tool_error_trace_carries_retryable_flag() {
    let tool_calls = vec![NativeToolCall {
        thought_signature: None,
        id: "c1".into(),
        name: "search".into(),
        arguments: serde_json::json!({}),
    }];
    let session = MockSession::new(vec![turn_started_event(), user_message_event("go")]);
    // `Transport` is a retryable `ToolError` variant (`is_retryable() == true`).
    let tools = ScriptedTools::new(vec![Err(ToolError::Transport {
        name: "search".into(),
        cause: "connection reset".into(),
    })]);
    let (sink, traced) = super::stability::RecordingTraceSink::new();
    let deps = HarnessDeps {
        tool_descriptor_lookup: None,
        session: session.clone(),
        tools: tools.clone(),
        llm: CapturingProvider::with_tool_calls("calling…", tool_calls),
        robustness_profile: crate::verification::ModelRobustnessProfile::conservative(),
        verifier_chain: None,
        context_budget: None,
        context_compactor: None,
        context_fabric: None,
        trace_sink: Some(sink as Arc<dyn crate::harness::TraceSink>),
        system_prompt: None,
        system_prompt_parts: None,
        recall_context: None,
        guardrails: None,
        max_iterations: None,
        power: None,
        stall_config: None,
        consecutive_failure_cap: None,
        turn_timeout: None,
        turn_budget: None,
        result_store: None,
        session_epoch_registrar: None,
        tool_signal_sink: std::sync::Arc::new(crate::memory::tool_signal_sink::NoopToolSignalSink),
        in_flight_tool_calls: None,
        parallel_tool_concurrency: None,
    };
    let harness = AgentHarness::new(deps);
    // TurnState is must_use; this test drives the loop once and inspects
    // trace events rather than the returned loop-control signal.
    let _ = harness
        .run_turn(&sample_session_id(), &mut NoopHarnessCallback)
        .await
        .expect("run_turn should succeed");

    let events = traced.lock().unwrap_or_else(|e| e.into_inner());
    let retryable = events.iter().find_map(|e| match e {
        crate::harness::trace::LoopTraceEvent::ToolCallCompleted {
            result: crate::tools::runtime::ToolResult::Error { retryable, .. },
            ..
        } => Some(*retryable),
        _ => None,
    });
    assert_eq!(
        retryable,
        Some(true),
        "a Transport (retryable) tool error must trace as retryable: true",
    );
}

// --- G3: tool-name auto-repair --------------------------------------------

/// ToolService that only knows lowercase tool names — `describe()` returns
/// `Some` only for the lowercase form. `execute()` records every name it
/// receives so the test can verify the harness sent the repaired form.
struct LowercaseOnlyTools {
    known: &'static str,
    calls: Mutex<Vec<String>>,
}

impl LowercaseOnlyTools {
    fn new(known: &'static str) -> Arc<Self> {
        Arc::new(Self {
            known,
            calls: Mutex::new(Vec::new()),
        })
    }

    async fn names_seen(&self) -> Vec<String> {
        self.calls.lock().await.clone()
    }
}

#[async_trait]
impl ToolService for LowercaseOnlyTools {
    async fn execute(
        &self,
        name: &str,
        _input: serde_json::Value,
    ) -> Result<ToolOutput, ToolError> {
        self.calls.lock().await.push(name.to_string());
        if name == self.known {
            Ok(ok_output(serde_json::json!({"ok": true})))
        } else {
            Err(ToolError::Other(format!("unknown tool: {name}")))
        }
    }

    async fn list(&self) -> Vec<ToolDefinition> {
        vec![ToolDefinition {
            name: self.known.to_string(),
            description: String::new(),
            input_schema: serde_json::json!({}),
            source: crate::tools::service::ToolSource::Builtin,
            metadata: Default::default(),
        }]
    }

    async fn describe(&self, name: &str) -> Option<ToolDefinition> {
        if name == self.known {
            Some(ToolDefinition {
                name: self.known.to_string(),
                description: String::new(),
                input_schema: serde_json::json!({}),
                source: crate::tools::service::ToolSource::Builtin,
                metadata: Default::default(),
            })
        } else {
            None
        }
    }

    fn metadata_schema(&self) -> std::sync::Arc<[crate::tool_metadata::ToolDefinition]> {
        std::sync::Arc::from([])
    }
}

/// G3: a model that emits a CamelCase tool name (`Read_File`) when the
/// registry only knows the lowercase form (`read_file`) gets a silent
/// rename — the underlying ToolService.execute is invoked under the
/// repaired name, the call succeeds, and no ToolError event is emitted.
#[tokio::test]
async fn g3_repairs_case_mismatched_tool_name() {
    let session = MockSession::new(vec![turn_started_event(), user_message_event("do it")]);
    let tools = LowercaseOnlyTools::new("read_file");

    let deps = HarnessDeps {
        tool_descriptor_lookup: None,
        session: session.clone(),
        tools: tools.clone(),
        llm: CapturingProvider::with_tool_calls(
            "calling…",
            vec![NativeToolCall {
                thought_signature: None,
                id: "c1".into(),
                name: "Read_File".into(),
                arguments: serde_json::json!({"path": "a.txt"}),
            }],
        ),
        robustness_profile: crate::verification::ModelRobustnessProfile::conservative(),
        verifier_chain: None,
        context_budget: None,
        context_compactor: None,
        context_fabric: None,
        trace_sink: None,
        system_prompt: None,
        system_prompt_parts: None,
        recall_context: None,
        guardrails: None,
        max_iterations: None,
        power: None,
        stall_config: None,
        consecutive_failure_cap: None,
        turn_timeout: None,
        turn_budget: None,
        result_store: None,
        session_epoch_registrar: None,
        tool_signal_sink: std::sync::Arc::new(crate::memory::tool_signal_sink::NoopToolSignalSink),
        in_flight_tool_calls: None,
        parallel_tool_concurrency: None,
    };
    let harness = AgentHarness::new(deps);
    let state = harness
        .run_turn(&sample_session_id(), &mut NoopHarnessCallback)
        .await
        .expect("run_turn ok");
    assert_eq!(state, TurnState::Continue);

    let names = tools.names_seen().await;
    assert_eq!(
        names,
        vec!["read_file".to_string()],
        "execute() must see the repaired lowercase name",
    );

    let events = session.snapshot().await;
    let errors = events
        .iter()
        .filter(|r| matches!(r.event, SessionEvent::ToolError { .. }))
        .count();
    assert_eq!(errors, 0, "repaired call must succeed, no ToolError");
    let results = events
        .iter()
        .filter(|r| matches!(r.event, SessionEvent::ToolResult { .. }))
        .count();
    assert_eq!(results, 1, "repaired call produces exactly one ToolResult");
}

/// G3 negative case: if the lowercase variant is ALSO unknown, the call
/// proceeds with the original name and the normal ToolError path fires.
/// No silent rename, no shadow execution.
#[tokio::test]
async fn g3_does_not_repair_when_lowercase_is_also_unknown() {
    let session = MockSession::new(vec![turn_started_event(), user_message_event("do it")]);
    let tools = LowercaseOnlyTools::new("read_file");

    let deps = HarnessDeps {
        tool_descriptor_lookup: None,
        session: session.clone(),
        tools: tools.clone(),
        llm: CapturingProvider::with_tool_calls(
            "calling…",
            vec![NativeToolCall {
                thought_signature: None,
                id: "c1".into(),
                name: "TotallyUnknownTool".into(),
                arguments: serde_json::json!({}),
            }],
        ),
        robustness_profile: crate::verification::ModelRobustnessProfile::conservative(),
        verifier_chain: None,
        context_budget: None,
        context_compactor: None,
        context_fabric: None,
        trace_sink: None,
        system_prompt: None,
        system_prompt_parts: None,
        recall_context: None,
        guardrails: None,
        max_iterations: None,
        power: None,
        stall_config: None,
        consecutive_failure_cap: None,
        turn_timeout: None,
        turn_budget: None,
        result_store: None,
        session_epoch_registrar: None,
        tool_signal_sink: std::sync::Arc::new(crate::memory::tool_signal_sink::NoopToolSignalSink),
        in_flight_tool_calls: None,
        parallel_tool_concurrency: None,
    };
    let harness = AgentHarness::new(deps);
    let _ = harness
        .run_turn(&sample_session_id(), &mut NoopHarnessCallback)
        .await
        .expect("run_turn returns Ok even on tool error");

    let names = tools.names_seen().await;
    assert_eq!(
        names,
        vec!["TotallyUnknownTool".to_string()],
        "execute() must see the original (untouched) name",
    );
    let events = session.snapshot().await;
    let errors = events
        .iter()
        .filter(|r| matches!(r.event, SessionEvent::ToolError { .. }))
        .count();
    assert_eq!(errors, 1, "unknown tool must surface as ToolError");
}

// --- G1: MAX_STEPS soft hint ----------------------------------------------

/// G1: when `max_iterations` is set and this is the last allowed turn,
/// the assembled messages must include a trailing user-role
/// `<system-reminder>` warning the model to respond with text only. Saves
/// the post-hoc C1 grace-turn LLM round-trip in the common case.
#[tokio::test]
async fn g1_last_step_injects_max_steps_hint() {
    let session = MockSession::new(vec![turn_started_event(), user_message_event("do it")]);
    let tools = ScriptedTools::new(vec![]);
    let provider = CapturingProvider::text_only("final summary");

    let deps = HarnessDeps {
        tool_descriptor_lookup: None,
        session: session.clone(),
        tools,
        llm: provider.clone(),
        robustness_profile: crate::verification::ModelRobustnessProfile::conservative(),
        verifier_chain: None,
        context_budget: None,
        context_compactor: None,
        context_fabric: None,
        trace_sink: None,
        system_prompt: None,
        system_prompt_parts: None,
        recall_context: None,
        guardrails: None,
        // cap=1, fresh session → iterations passed = 1, 1+1 >= 1 → hint injects.
        max_iterations: Some(1),
        power: None,
        stall_config: None,
        consecutive_failure_cap: None,
        turn_timeout: None,
        turn_budget: None,
        result_store: None,
        session_epoch_registrar: None,
        tool_signal_sink: std::sync::Arc::new(crate::memory::tool_signal_sink::NoopToolSignalSink),
        in_flight_tool_calls: None,
        parallel_tool_concurrency: None,
    };
    let harness = AgentHarness::new(deps);
    let _ = harness
        .run_turn(&sample_session_id(), &mut NoopHarnessCallback)
        .await
        .expect("run_turn ok");

    let req = provider.last_request_messages().await.expect("captured");
    let last_user_text = req
        .iter()
        .rev()
        .find_map(|m| match m {
            UnifiedMessage::User { content } => content.first().and_then(|b| match b {
                ContentBlock::Text { text, .. } => Some(text.clone()),
                _ => None,
            }),
            _ => None,
        })
        .expect("a user message in the request");
    assert!(
        last_user_text.contains(crate::thinker::nudges::MAX_STEPS_HINT),
        "last-step hint must be present in the prompt; got: {last_user_text}",
    );
}

/// G1 negative: when there are plenty of iterations left, no hint should
/// be injected.
#[tokio::test]
async fn g1_does_not_inject_when_not_last_step() {
    let session = MockSession::new(vec![turn_started_event(), user_message_event("do it")]);
    let tools = ScriptedTools::new(vec![]);
    let provider = CapturingProvider::text_only("ok");

    let deps = HarnessDeps {
        tool_descriptor_lookup: None,
        session: session.clone(),
        tools,
        llm: provider.clone(),
        robustness_profile: crate::verification::ModelRobustnessProfile::conservative(),
        verifier_chain: None,
        context_budget: None,
        context_compactor: None,
        context_fabric: None,
        trace_sink: None,
        system_prompt: None,
        system_prompt_parts: None,
        recall_context: None,
        guardrails: None,
        // cap=10, fresh session → iterations=1, 1+1=2 < 10 → no hint.
        max_iterations: Some(10),
        power: None,
        stall_config: None,
        consecutive_failure_cap: None,
        turn_timeout: None,
        turn_budget: None,
        result_store: None,
        session_epoch_registrar: None,
        tool_signal_sink: std::sync::Arc::new(crate::memory::tool_signal_sink::NoopToolSignalSink),
        in_flight_tool_calls: None,
        parallel_tool_concurrency: None,
    };
    let harness = AgentHarness::new(deps);
    let _ = harness
        .run_turn(&sample_session_id(), &mut NoopHarnessCallback)
        .await
        .expect("run_turn ok");

    let req = provider.last_request_messages().await.expect("captured");
    let any_user_text: String = req
        .iter()
        .filter_map(|m| match m {
            UnifiedMessage::User { content } => content.first().and_then(|b| match b {
                ContentBlock::Text { text, .. } => Some(text.clone()),
                _ => None,
            }),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !any_user_text.contains(crate::thinker::nudges::MAX_STEPS_HINT),
        "hint must NOT appear when iterations remain; got: {any_user_text}",
    );
}

// =============================================================================
// Parallel-dispatch fast path (opencode-parity)
// =============================================================================

/// When every call in a batch reports concurrent-safe and the harness has
/// `parallel_tool_concurrency` wired, the Act phase overlaps execution. We
/// assert this two ways:
///
/// 1. Wall-clock: 3 calls × 200ms delay each finish in well under 600ms
///    (the serial-path lower bound).
/// 2. Request ordering: ToolCallRequested events preserve model input order
///    and each call receives a durable result.
#[tokio::test]
async fn act_parallel_overlaps_concurrent_safe_calls_and_preserves_order() {
    let tool_calls = vec![
        NativeToolCall {
            thought_signature: None,
            id: "p1".into(),
            name: "read_file".into(),
            arguments: serde_json::json!({"path": "a.txt"}),
        },
        NativeToolCall {
            thought_signature: None,
            id: "p2".into(),
            name: "read_file".into(),
            arguments: serde_json::json!({"path": "b.txt"}),
        },
        NativeToolCall {
            thought_signature: None,
            id: "p3".into(),
            name: "read_file".into(),
            arguments: serde_json::json!({"path": "c.txt"}),
        },
    ];

    let session = MockSession::new(vec![turn_started_event(), user_message_event("do it")]);
    let tools = ScriptedTools::new_concurrent(
        vec![
            Ok(ok_output(serde_json::json!({"content": "A"}))),
            Ok(ok_output(serde_json::json!({"content": "B"}))),
            Ok(ok_output(serde_json::json!({"content": "C"}))),
        ],
        std::time::Duration::from_millis(200),
    );

    let deps = HarnessDeps {
        tool_descriptor_lookup: Some(Arc::new(StaticToolDescriptorLookup)),
        session: session.clone(),
        tools: tools.clone(),
        llm: CapturingProvider::with_tool_calls("calling…", tool_calls.clone()),
        robustness_profile: crate::verification::ModelRobustnessProfile::conservative(),
        verifier_chain: None,
        context_budget: None,
        context_compactor: None,
        context_fabric: None,
        trace_sink: None,
        system_prompt: None,
        system_prompt_parts: None,
        recall_context: None,
        guardrails: None,
        max_iterations: None,
        power: None,
        stall_config: None,
        consecutive_failure_cap: None,
        turn_timeout: None,
        turn_budget: None,
        result_store: None,
        session_epoch_registrar: None,
        tool_signal_sink: std::sync::Arc::new(crate::memory::tool_signal_sink::NoopToolSignalSink),
        in_flight_tool_calls: None,
        parallel_tool_concurrency: Some(8),
    };
    let harness = AgentHarness::new(deps);

    let started = std::time::Instant::now();
    let state = harness
        .run_turn(&sample_session_id(), &mut NoopHarnessCallback)
        .await
        .expect("run_turn should succeed");
    let elapsed = started.elapsed();
    assert_eq!(state, TurnState::Continue);

    // 1. Wall-clock parity assertion. Serial would take ≥600ms; parallel
    //    should finish in well under that. Allow 500ms slack for slow CI.
    assert!(
        elapsed < std::time::Duration::from_millis(500),
        "parallel dispatch should overlap execution: 3×200ms calls took {:?}",
        elapsed
    );

    // 2. Requests retain their input order. Each has a committed result.
    let events = session.snapshot().await;
    let requested_ids: Vec<String> = events
        .iter()
        .filter_map(|r| match &r.event {
            SessionEvent::ToolCallRequested { call_id, .. } => Some(call_id.clone()),
            _ => None,
        })
        .collect();
    let mut result_ids: Vec<String> = events
        .iter()
        .filter_map(|r| match &r.event {
            SessionEvent::ToolResult { call_id, .. } => Some(call_id.clone()),
            _ => None,
        })
        .collect();
    result_ids.sort();
    assert_eq!(
        requested_ids,
        vec!["p1".to_string(), "p2".to_string(), "p3".to_string()],
        "ToolCallRequested events must be emitted in input order",
    );
    assert_eq!(
        result_ids,
        vec!["p1".to_string(), "p2".to_string(), "p3".to_string()],
        "every requested call must have a ToolResult",
    );
    let identities = events
        .iter()
        .filter_map(|record| match &record.event {
            SessionEvent::ToolCallRequested { identity, .. } => identity.as_ref(),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(identities.len(), 3, "parallel requests must carry identity");
    assert!(identities.iter().all(|identity| {
        identity.schema_version == SCHEMA_VERSION
            && identity.revision == 7
            && identity.replay_policy == ReplayPolicy::Safe
    }));

    // The execution log records the actual ToolService::execute order. With
    // a concurrency cap of 8 and 3 calls, all three should kick off before
    // any completes (i.e., before the 200ms delay elapses).
    let log = tools.calls().await;
    assert_eq!(log.len(), 3, "every call must reach execute()");
}

// -- Completion-order live events ---------------------------------------------

/// Sleeps for `delay_ms` from the call's own arguments, then succeeds. Lets a
/// single batch mix a slow and a fast call, which a sticky per-service delay
/// (`ScriptedTools::exec_delay`) cannot express.
struct DelayByArgTools;

#[async_trait]
impl ToolService for DelayByArgTools {
    async fn execute(
        &self,
        _name: &str,
        input: serde_json::Value,
    ) -> Result<ToolOutput, ToolError> {
        let ms = input
            .get("delay_ms")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        if ms > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
        }
        Ok(ok_output(serde_json::json!({ "slept_ms": ms })))
    }

    async fn list(&self) -> Vec<ToolDefinition> {
        Vec::new()
    }

    async fn describe(&self, _name: &str) -> Option<ToolDefinition> {
        None
    }

    fn metadata_schema(&self) -> std::sync::Arc<[crate::tool_metadata::ToolDefinition]> {
        std::sync::Arc::from([])
    }

    async fn call_concurrency_claim(
        &self,
        _name: &str,
        _input: &serde_json::Value,
    ) -> crate::tools::concurrency::ConcurrencyClaim {
        crate::tools::concurrency::ConcurrencyClaim::Shared
    }
}

/// Records every `on_tool_call_done` in firing order, with its duration.
#[derive(Default)]
struct DoneOrderCallback {
    done: Vec<(String, u64)>,
}

impl crate::harness::HarnessCallback for DoneOrderCallback {
    fn on_tool_call_done(
        &mut self,
        id: &str,
        _result: Option<&crate::session::events::ToolOutput>,
        _error: Option<&str>,
        duration_ms: u64,
    ) {
        self.done.push((id.to_string(), duration_ms));
    }
}

/// A fast parallel call commits its result and publishes its completion
/// without waiting for the slow sibling. Its duration reflects its own work.
#[tokio::test]
async fn act_parallel_fires_live_done_in_completion_order_with_real_durations() {
    let tool_calls = vec![
        NativeToolCall {
            thought_signature: None,
            id: "p-slow".into(),
            name: "sleep_tool".into(),
            arguments: serde_json::json!({"delay_ms": 300}),
        },
        NativeToolCall {
            thought_signature: None,
            id: "p-fast".into(),
            name: "sleep_tool".into(),
            arguments: serde_json::json!({"delay_ms": 25}),
        },
    ];

    let session = MockSession::new(vec![turn_started_event(), user_message_event("do it")]);
    let deps = HarnessDeps {
        tool_descriptor_lookup: None,
        session: session.clone(),
        tools: Arc::new(DelayByArgTools),
        llm: CapturingProvider::with_tool_calls("calling…", tool_calls.clone()),
        robustness_profile: crate::verification::ModelRobustnessProfile::conservative(),
        verifier_chain: None,
        context_budget: None,
        context_compactor: None,
        context_fabric: None,
        trace_sink: None,
        system_prompt: None,
        system_prompt_parts: None,
        recall_context: None,
        guardrails: None,
        max_iterations: None,
        power: None,
        stall_config: None,
        consecutive_failure_cap: None,
        turn_timeout: None,
        turn_budget: None,
        result_store: None,
        session_epoch_registrar: None,
        tool_signal_sink: std::sync::Arc::new(crate::memory::tool_signal_sink::NoopToolSignalSink),
        in_flight_tool_calls: None,
        parallel_tool_concurrency: Some(8),
    };
    let harness = AgentHarness::new(deps);

    let mut callback = DoneOrderCallback::default();
    let state = harness
        .run_turn(&sample_session_id(), &mut callback)
        .await
        .expect("run_turn should succeed");
    assert_eq!(state, TurnState::Continue);

    // Live events fire in COMPLETION order: the fast call first…
    let done_ids: Vec<&str> = callback.done.iter().map(|(id, _)| id.as_str()).collect();
    assert_eq!(
        done_ids,
        vec!["p-fast", "p-slow"],
        "live done events must fire in completion order, not input order",
    );
    // …and its duration is its own wall clock, not the slow sibling's wait.
    let fast_dur = callback.done[0].1;
    assert!(
        fast_dur < 250,
        "the fast call's live duration must not be inflated by head-of-line \
         waiting (got {fast_dur}ms; the slow sibling sleeps 300ms)",
    );

    // Results are committed in completion order.
    let events = session.snapshot().await;
    let result_ids: Vec<String> = events
        .iter()
        .filter_map(|r| match &r.event {
            SessionEvent::ToolResult { call_id, .. } => Some(call_id.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        result_ids,
        vec!["p-fast".to_string(), "p-slow".to_string()],
        "ToolResult session events must follow completion order",
    );
}

/// When even one call in a batch is concurrent-unsafe, the fast path bows
/// out and the existing serial loop handles the whole batch. Wall-clock is
/// the cheapest signal: a 2-call batch with 200ms delay each must take
/// ≥400ms serially.
#[tokio::test]
async fn act_falls_back_to_serial_when_any_call_is_unsafe() {
    let tool_calls = vec![
        NativeToolCall {
            thought_signature: None,
            id: "s1".into(),
            name: "safe".into(),
            arguments: serde_json::json!({"k": 1}),
        },
        NativeToolCall {
            thought_signature: None,
            id: "u1".into(),
            name: "unsafe".into(),
            arguments: serde_json::json!({"k": 2}),
        },
    ];

    // `ScriptedTools::new` defaults to concurrent_safe = false, so even
    // though both names look benign, the harness sees the batch as unsafe
    // and routes through the serial loop.
    let tools = Arc::new(ScriptedTools {
        log: Mutex::new(Vec::new()),
        outcomes: Mutex::new(vec![
            Ok(ok_output(serde_json::json!({"ok": "s1"}))),
            Ok(ok_output(serde_json::json!({"ok": "u1"}))),
        ]),
        exec_delay: std::time::Duration::from_millis(200),
        concurrent_safe: false,
        recovery: RecoveryTools::ALL,
        capture_effective: false,
    });
    let session = MockSession::new(vec![turn_started_event(), user_message_event("do it")]);

    let deps = HarnessDeps {
        tool_descriptor_lookup: None,
        session: session.clone(),
        tools: tools.clone(),
        llm: CapturingProvider::with_tool_calls("calling…", tool_calls),
        robustness_profile: crate::verification::ModelRobustnessProfile::conservative(),
        verifier_chain: None,
        context_budget: None,
        context_compactor: None,
        context_fabric: None,
        trace_sink: None,
        system_prompt: None,
        system_prompt_parts: None,
        recall_context: None,
        guardrails: None,
        max_iterations: None,
        power: None,
        stall_config: None,
        consecutive_failure_cap: None,
        turn_timeout: None,
        turn_budget: None,
        result_store: None,
        session_epoch_registrar: None,
        tool_signal_sink: std::sync::Arc::new(crate::memory::tool_signal_sink::NoopToolSignalSink),
        in_flight_tool_calls: None,
        parallel_tool_concurrency: Some(8),
    };
    let harness = AgentHarness::new(deps);

    let started = std::time::Instant::now();
    // TurnState is must_use; this test measures wall-clock fallback timing,
    // not the returned loop-control signal.
    let _ = harness
        .run_turn(&sample_session_id(), &mut NoopHarnessCallback)
        .await
        .expect("run_turn should succeed");
    let elapsed = started.elapsed();
    assert!(
        elapsed >= std::time::Duration::from_millis(400),
        "serial fallback should take ≥400ms for 2×200ms calls; took {:?}",
        elapsed,
    );
}

// =============================================================================
// Cooperative steer checkpoint — deferred tool results
// =============================================================================

/// `emit_deferred_tool_results` must emit exactly one synthetic
/// `SessionEvent::ToolResult` per skipped call, in input order, carrying the
/// `"deferred": true` marker so the provider sees a result for every prior
/// `tool_use` block (otherwise the next request is rejected).
#[tokio::test]
async fn deferred_results_emit_one_tool_result_per_skipped_call() {
    let calls = vec![
        NativeToolCall {
            thought_signature: None,
            id: "call_a".into(),
            name: "read_file".into(),
            arguments: serde_json::json!({"path": "a"}),
        },
        NativeToolCall {
            thought_signature: None,
            id: "call_b".into(),
            name: "read_file".into(),
            arguments: serde_json::json!({"path": "b"}),
        },
    ];

    let session = MockSession::new(vec![]);
    let tools = ScriptedTools::new(vec![]);

    let deps = HarnessDeps {
        tool_descriptor_lookup: None,
        session: session.clone(),
        tools,
        llm: CapturingProvider::text_only("idle"),
        robustness_profile: crate::verification::ModelRobustnessProfile::conservative(),
        verifier_chain: None,
        context_budget: None,
        context_compactor: None,
        context_fabric: None,
        trace_sink: None,
        system_prompt: None,
        system_prompt_parts: None,
        recall_context: None,
        guardrails: None,
        max_iterations: None,
        power: None,
        stall_config: None,
        consecutive_failure_cap: None,
        turn_timeout: None,
        turn_budget: None,
        result_store: None,
        session_epoch_registrar: None,
        tool_signal_sink: std::sync::Arc::new(crate::memory::tool_signal_sink::NoopToolSignalSink),
        in_flight_tool_calls: None,
        parallel_tool_concurrency: None,
    };
    let harness = AgentHarness::new(deps);

    let sid = sample_session_id();
    let turn = uuid::Uuid::new_v4();

    harness
        .emit_deferred_tool_results(&sid, turn, &[])
        .await
        .expect("empty emit_deferred_tool_results should succeed");
    assert!(
        session.snapshot().await.is_empty(),
        "empty deferred calls must not write events"
    );

    harness
        .emit_deferred_tool_results(&sid, turn, &calls)
        .await
        .expect("emit_deferred_tool_results should succeed");

    let events = session.snapshot().await;
    let deferred: Vec<(String, serde_json::Value)> = events
        .iter()
        .filter_map(|r| match &r.event {
            SessionEvent::ToolResult {
                call_id, output, ..
            } => Some((call_id.clone(), output.value.clone())),
            _ => None,
        })
        .collect();

    assert_eq!(deferred.len(), 2, "one ToolResult per skipped call");
    assert_eq!(deferred[0].0, "call_a", "first result is call_a");
    assert_eq!(deferred[1].0, "call_b", "second result is call_b");
    assert_eq!(
        deferred[0].1["deferred"],
        serde_json::json!(true),
        "first result carries the deferred marker",
    );
    assert_eq!(
        deferred[1].1["deferred"],
        serde_json::json!(true),
        "second result carries the deferred marker",
    );
}

// -- Cooperative steer checkpoint (serial loop) ------------------------------

/// Assistant message event for steer-checkpoint seeding (mirrors the
/// `agent.rs` follow-up tests' field set).
fn assistant_message_event(text: &str) -> SessionEvent {
    SessionEvent::AssistantMessage {
        turn_id: uuid::Uuid::new_v4(),
        content: MessageContent {
            text: text.to_string(),
            blocks: Vec::new(),
            thinking: None,
            thinking_signature: None,
        },
        usage: None,
        at: now_ms(),
        model: None,
        model_provider: None,
        model_generation: None,
    }
}

/// Seed a session that, in order, holds: a non-synthetic user request, an
/// assistant "working on it" turn (so `has_unanswered_user_message`'s
/// assistant-turn guard is satisfied), and a non-synthetic mid-turn steer.
fn steer_seed() -> Vec<SessionEvent> {
    vec![
        user_message_event("original request"),
        assistant_message_event("working on it"),
        user_message_event("actually, stop and do X instead"),
    ]
}

fn read_call(id: &str, path: &str) -> NativeToolCall {
    NativeToolCall {
        thought_signature: None,
        id: id.into(),
        name: "read_file".into(),
        arguments: serde_json::json!({ "path": path }),
    }
}

#[tokio::test]
async fn serial_batch_defers_all_when_steer_present_before_first_call() {
    let session = MockSession::new(steer_seed());
    // No tools should run: a steer is already pending before the first call.
    let tools = ScriptedTools::new(vec![]);

    let deps = HarnessDeps {
        tool_descriptor_lookup: None,
        session: session.clone(),
        tools: tools.clone(),
        llm: CapturingProvider::text_only("idle"),
        robustness_profile: crate::verification::ModelRobustnessProfile::conservative(),
        verifier_chain: None,
        context_budget: None,
        context_compactor: None,
        context_fabric: None,
        trace_sink: None,
        system_prompt: None,
        system_prompt_parts: None,
        recall_context: None,
        guardrails: None,
        max_iterations: None,
        power: None,
        stall_config: None,
        consecutive_failure_cap: None,
        turn_timeout: None,
        turn_budget: None,
        result_store: None,
        session_epoch_registrar: None,
        tool_signal_sink: std::sync::Arc::new(crate::memory::tool_signal_sink::NoopToolSignalSink),
        in_flight_tool_calls: None,
        parallel_tool_concurrency: None,
    };
    let harness = AgentHarness::new(deps);

    // Watermark = seq 2 (the prompt covered the first two events); the steer
    // lands at seq 3, past the boundary, so `has_unanswered_user_message` fires.
    harness
        .last_prompt_seq
        .store(2, std::sync::atomic::Ordering::Relaxed);

    let sid = sample_session_id();
    let turn = uuid::Uuid::new_v4();
    let calls = vec![
        read_call("c1", "a"),
        read_call("c2", "b"),
        read_call("c3", "c"),
    ];

    let executed = harness
        .act(
            &sid,
            turn,
            calls,
            &mut NoopHarnessCallback,
            0,
            &tokio_util::sync::CancellationToken::new(),
        )
        .await
        .expect("act should succeed");

    assert_eq!(executed, 0, "no tool runs when a steer precedes the batch");
    assert_eq!(tools.calls().await.len(), 0, "no tool was executed");

    let deferred = session
        .snapshot()
        .await
        .into_iter()
        .filter(|r| {
            matches!(
                &r.event,
                SessionEvent::ToolResult { output, .. } if output.value["deferred"] == serde_json::json!(true)
            )
        })
        .count();
    assert_eq!(deferred, 3, "every call gets a deferred ToolResult");
}

#[tokio::test]
async fn serial_batch_runs_full_when_no_midturn_steer() {
    // Seed only the original request + assistant turn — no mid-turn steer.
    let session = MockSession::new(vec![
        user_message_event("original request"),
        assistant_message_event("working on it"),
    ]);
    let tools = ScriptedTools::new(vec![
        Ok(ToolOutput {
            value: serde_json::json!("ok1"),
            metadata: Default::default(),
        }),
        Ok(ToolOutput {
            value: serde_json::json!("ok2"),
            metadata: Default::default(),
        }),
    ]);

    let deps = HarnessDeps {
        tool_descriptor_lookup: None,
        session: session.clone(),
        tools: tools.clone(),
        llm: CapturingProvider::text_only("idle"),
        robustness_profile: crate::verification::ModelRobustnessProfile::conservative(),
        verifier_chain: None,
        context_budget: None,
        context_compactor: None,
        context_fabric: None,
        trace_sink: None,
        system_prompt: None,
        system_prompt_parts: None,
        recall_context: None,
        guardrails: None,
        max_iterations: None,
        power: None,
        stall_config: None,
        consecutive_failure_cap: None,
        turn_timeout: None,
        turn_budget: None,
        result_store: None,
        session_epoch_registrar: None,
        tool_signal_sink: std::sync::Arc::new(crate::memory::tool_signal_sink::NoopToolSignalSink),
        in_flight_tool_calls: None,
        parallel_tool_concurrency: None,
    };
    let harness = AgentHarness::new(deps);

    harness
        .last_prompt_seq
        .store(2, std::sync::atomic::Ordering::Relaxed);

    let sid = sample_session_id();
    let turn = uuid::Uuid::new_v4();
    let calls = vec![read_call("c1", "a"), read_call("c2", "b")];

    let executed = harness
        .act(
            &sid,
            turn,
            calls,
            &mut NoopHarnessCallback,
            0,
            &tokio_util::sync::CancellationToken::new(),
        )
        .await
        .expect("act should succeed");

    assert_eq!(executed, 2, "both tools run when no steer is pending");

    let deferred = session
        .snapshot()
        .await
        .into_iter()
        .filter(|r| {
            matches!(
                &r.event,
                SessionEvent::ToolResult { output, .. } if output.value["deferred"] == serde_json::json!(true)
            )
        })
        .count();
    assert_eq!(deferred, 0, "no deferred results without a mid-turn steer");
}

// -- Cooperative steer checkpoint (multi-group boundary) ---------------------

/// A steer present before the batch defers *every* call regardless of how the
/// batch partitions: the group-boundary checkpoint fires before launching the
/// first group, so `executed == 0` and all calls get a deferred ToolResult.
///
// NOTE: `ScriptedTools` does not override `call_concurrency_claim`, so with
// `concurrent_safe: true` every call yields a `ConcurrencyClaim::Shared`.
// `Shared` claims never conflict, so `partition_parallel_groups` collapses the
// batch into a *single* parallel group `[(0, 3)]`. That single group still has
// `end - start >= 2`, so `act` enters the multi-group loop (it does not route
// to the serial fast-path), exercising the new group-boundary branch — but it
// is NOT a real >= 2-group partition. The mocks cannot produce one: a
// per-call mix of `Shared`/`Global` would require an override of
// `call_concurrency_claim`, and `ScriptedTools` reports a uniform
// `concurrent_safe` for all calls. The group-boundary branch shares its
// predicate (`has_unanswered_user_message`) and helper
// (`emit_deferred_tool_results`) with the serial loop, so the multi-group
// defer behaviour for >= 2 groups is covered by code inspection.
#[tokio::test]
async fn group_boundary_defers_remaining_groups_when_steer_present() {
    let session = MockSession::new(steer_seed());
    // No tools should run: a steer is already pending before the first group.
    let tools = ScriptedTools::new_concurrent(vec![], std::time::Duration::ZERO);

    let deps = HarnessDeps {
        tool_descriptor_lookup: None,
        session: session.clone(),
        tools: tools.clone(),
        llm: CapturingProvider::text_only("idle"),
        robustness_profile: crate::verification::ModelRobustnessProfile::conservative(),
        verifier_chain: None,
        context_budget: None,
        context_compactor: None,
        context_fabric: None,
        trace_sink: None,
        system_prompt: None,
        system_prompt_parts: None,
        recall_context: None,
        guardrails: None,
        max_iterations: None,
        power: None,
        stall_config: None,
        consecutive_failure_cap: None,
        turn_timeout: None,
        turn_budget: None,
        result_store: None,
        session_epoch_registrar: None,
        tool_signal_sink: std::sync::Arc::new(crate::memory::tool_signal_sink::NoopToolSignalSink),
        in_flight_tool_calls: None,
        parallel_tool_concurrency: Some(2),
    };
    let harness = AgentHarness::new(deps);

    // Watermark = seq 2 (the prompt covered the first two events); the steer
    // lands at seq 3, past the boundary, so `has_unanswered_user_message` fires.
    harness
        .last_prompt_seq
        .store(2, std::sync::atomic::Ordering::Relaxed);

    let sid = sample_session_id();
    let turn = uuid::Uuid::new_v4();
    let calls = vec![
        read_call("c1", "a"),
        read_call("c2", "b"),
        read_call("c3", "c"),
    ];

    let executed = harness
        .act(
            &sid,
            turn,
            calls,
            &mut NoopHarnessCallback,
            0,
            &tokio_util::sync::CancellationToken::new(),
        )
        .await
        .expect("act should succeed");

    assert_eq!(executed, 0, "no group runs when a steer precedes the batch");
    assert_eq!(tools.calls().await.len(), 0, "no tool was executed");

    let deferred = session
        .snapshot()
        .await
        .into_iter()
        .filter(|r| {
            matches!(
                &r.event,
                SessionEvent::ToolResult { output, .. } if output.value["deferred"] == serde_json::json!(true)
            )
        })
        .count();
    assert_eq!(deferred, 3, "every call gets a deferred ToolResult");
}

// -- Per-tool budget resolution (production ToolService) ---------------------

/// A `LoopTool` that overruns any sane budget. It declares 50ms for itself —
/// the seam MCP tools use to publish their owning server's request timeout —
/// and is absent from the builtin budget table, so before the definition
/// builders learned to resolve a budget for every tool it advertised `None`.
struct SlowUnlistedTool;

#[async_trait]
impl crate::tools::runtime::LoopTool for SlowUnlistedTool {
    fn name(&self) -> &str {
        "slow_unlisted_tool"
    }
    fn description(&self) -> &str {
        "sleeps well past its budget"
    }
    fn schema(&self) -> serde_json::Value {
        serde_json::json!({ "type": "object" })
    }
    async fn execute(
        &self,
        _input: serde_json::Value,
        _cancel: tokio_util::sync::CancellationToken,
    ) -> crate::tools::runtime::ToolResult {
        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        crate::tools::runtime::ToolResult::Success {
            output: serde_json::json!("never reached"),
        }
    }
    fn is_concurrent_safe(&self, _input: &serde_json::Value) -> bool {
        // Pin the call to the serial dispatch path so the assertion is about
        // the budget branch, not about which path a one-call batch takes.
        false
    }
    fn max_duration_ms(&self) -> Option<u64> {
        Some(50)
    }
}

/// A tool that overruns its wall-clock budget must come back as a recoverable
/// `ToolError` the next Think turn can react to — not as `HarnessError::StalledTurn`,
/// which kills the entire run.
///
/// Regression: the budget only ever reached the harness for the 19 builtins in
/// `tools::budget`'s table. Every other tool — every MCP tool, plugin, skill,
/// `ask_user`, `subagent` — described itself with `max_duration_ms: None`, and
/// `None` is exactly the branch that aborts the run. This drives the real
/// production `ToolService` (`ScopedToolService`) so the whole resolution chain
/// (`LoopTool::max_duration_ms` → builtin table → default) is under test.
#[tokio::test]
async fn overrunning_tool_yields_recoverable_error_not_stalled_turn() {
    let mut registry = crate::tools::runtime::LoopToolRegistry::new();
    registry.register(Box::new(SlowUnlistedTool));
    let tools: Arc<dyn ToolService> = Arc::new(crate::tools::ScopedToolService::new(
        Arc::new(registry),
        std::collections::BTreeSet::new(),
    ));

    let session = durable_session().await;
    let deps = HarnessDeps {
        tool_descriptor_lookup: None,
        session: session.clone(),
        tools,
        llm: CapturingProvider::text_only("idle"),
        robustness_profile: crate::verification::ModelRobustnessProfile::conservative(),
        verifier_chain: None,
        context_budget: None,
        context_compactor: None,
        context_fabric: None,
        trace_sink: None,
        system_prompt: None,
        system_prompt_parts: None,
        recall_context: None,
        guardrails: None,
        max_iterations: None,
        power: None,
        stall_config: None,
        consecutive_failure_cap: None,
        // The harness-wide fallback: the clock that used to kill the run for
        // every tool the budget table did not name.
        turn_timeout: Some(std::time::Duration::from_millis(300)),
        turn_budget: None,
        result_store: None,
        session_epoch_registrar: None,
        tool_signal_sink: std::sync::Arc::new(crate::memory::tool_signal_sink::NoopToolSignalSink),
        in_flight_tool_calls: None,
        parallel_tool_concurrency: None,
    };
    let harness = AgentHarness::new(deps);

    let executed = harness
        .act(
            &sample_session_id(),
            uuid::Uuid::new_v4(),
            vec![NativeToolCall {
                thought_signature: None,
                id: "c1".into(),
                name: "slow_unlisted_tool".into(),
                arguments: serde_json::json!({}),
            }],
            &mut NoopHarnessCallback,
            0,
            &tokio_util::sync::CancellationToken::new(),
        )
        .await
        .expect("a per-tool budget overrun must not abort the run");

    assert_eq!(executed, 0, "the call timed out, so nothing succeeded");

    let errors = session
        .get_events(&sample_session_id(), None, None)
        .await
        .unwrap()
        .into_iter()
        .filter(|r| matches!(&r.event, SessionEvent::ToolError { .. }))
        .count();
    assert_eq!(
        errors, 1,
        "the overrun must be persisted as a ToolError the model can react to"
    );
}

/// A `LoopTool` that declares nothing and is absent from the builtin budget
/// table — the shape of every MCP tool, plugin, skill, and the ~100 builtins
/// the table never named. It is slower than the harness-wide fallback but well
/// inside any sane per-tool budget.
struct UndeclaredSlowishTool;

#[async_trait]
impl crate::tools::runtime::LoopTool for UndeclaredSlowishTool {
    fn name(&self) -> &str {
        "undeclared_tool"
    }
    fn description(&self) -> &str {
        "slower than the harness fallback, faster than its own budget"
    }
    fn schema(&self) -> serde_json::Value {
        serde_json::json!({ "type": "object" })
    }
    async fn execute(
        &self,
        _input: serde_json::Value,
        _cancel: tokio_util::sync::CancellationToken,
    ) -> crate::tools::runtime::ToolResult {
        tokio::time::sleep(std::time::Duration::from_millis(400)).await;
        crate::tools::runtime::ToolResult::Success {
            output: serde_json::json!("done"),
        }
    }
    fn is_concurrent_safe(&self, _input: &serde_json::Value) -> bool {
        false
    }
}

/// The harness-wide `turn_timeout` must no longer be the clock a tool call is
/// judged by. It was, for every tool the budget table did not name: the call
/// was killed at the fallback (120s in production) and — because the budget
/// came back `None` — the kill aborted the whole run instead of erroring the
/// call. Here the fallback is 100ms and the tool takes 400ms; it must survive,
/// because it now resolves its own (default) budget.
#[tokio::test]
async fn undeclared_tool_is_not_judged_by_the_harness_turn_timeout() {
    let mut registry = crate::tools::runtime::LoopToolRegistry::new();
    registry.register(Box::new(UndeclaredSlowishTool));
    let tools: Arc<dyn ToolService> = Arc::new(crate::tools::ScopedToolService::new(
        Arc::new(registry),
        std::collections::BTreeSet::new(),
    ));

    let session = durable_session().await;
    let deps = HarnessDeps {
        tool_descriptor_lookup: None,
        session: session.clone(),
        tools,
        llm: CapturingProvider::text_only("idle"),
        robustness_profile: crate::verification::ModelRobustnessProfile::conservative(),
        verifier_chain: None,
        context_budget: None,
        context_compactor: None,
        context_fabric: None,
        trace_sink: None,
        system_prompt: None,
        system_prompt_parts: None,
        recall_context: None,
        guardrails: None,
        max_iterations: None,
        power: None,
        stall_config: None,
        consecutive_failure_cap: None,
        turn_timeout: Some(std::time::Duration::from_millis(100)),
        turn_budget: None,
        result_store: None,
        session_epoch_registrar: None,
        tool_signal_sink: std::sync::Arc::new(crate::memory::tool_signal_sink::NoopToolSignalSink),
        in_flight_tool_calls: None,
        parallel_tool_concurrency: None,
    };
    let harness = AgentHarness::new(deps);

    let executed = harness
        .act(
            &sample_session_id(),
            uuid::Uuid::new_v4(),
            vec![NativeToolCall {
                thought_signature: None,
                id: "c1".into(),
                name: "undeclared_tool".into(),
                arguments: serde_json::json!({}),
            }],
            &mut NoopHarnessCallback,
            0,
            &tokio_util::sync::CancellationToken::new(),
        )
        .await
        .expect("an undeclared tool must not be stalled out by the turn_timeout");

    assert_eq!(
        executed, 1,
        "the call had time to finish under its own budget"
    );
}

// -- The Act-period clock sits BELOW the approval gate ------------------------

/// Deps around a real `ScopedToolService`. `turn_timeout` is deliberately set:
/// it must have no bearing on Act any more — its one legitimate home is
/// `think.rs::race_llm_call`, where no human stands in front of the future.
fn scoped_deps(session: Arc<dyn SessionService>, tools: Arc<dyn ToolService>) -> HarnessDeps {
    HarnessDeps {
        tool_descriptor_lookup: None,
        session,
        tools,
        llm: CapturingProvider::text_only("idle"),
        robustness_profile: crate::verification::ModelRobustnessProfile::conservative(),
        verifier_chain: None,
        context_budget: None,
        context_compactor: None,
        context_fabric: None,
        trace_sink: None,
        system_prompt: None,
        system_prompt_parts: None,
        recall_context: None,
        guardrails: None,
        max_iterations: None,
        power: None,
        stall_config: None,
        consecutive_failure_cap: None,
        turn_timeout: Some(std::time::Duration::from_secs(120)),
        turn_budget: None,
        result_store: None,
        session_epoch_registrar: None,
        tool_signal_sink: std::sync::Arc::new(crate::memory::tool_signal_sink::NoopToolSignalSink),
        in_flight_tool_calls: None,
        parallel_tool_concurrency: None,
    }
}

fn one_call(id: &str, name: &str) -> Vec<NativeToolCall> {
    vec![NativeToolCall {
        thought_signature: None,
        id: id.into(),
        name: name.into(),
        arguments: serde_json::json!({}),
    }]
}

/// An operator who takes five seconds to read the command, then approves it.
struct SlowOperator;

#[async_trait]
impl crate::sandbox::exec_approval::gate::ApprovalRequester for SlowOperator {
    async fn request_approval(
        &self,
        _action: &crate::sandbox::exec_approval::ApprovalAction,
    ) -> crate::sandbox::exec_approval::gate::ApprovalResponse {
        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        crate::sandbox::exec_approval::gate::ApprovalOutcome::Approved.into()
    }
}

/// A confirm-gated tool with a 3s budget that runs for 1s once approved.
struct GatedTool;

#[async_trait]
impl crate::tools::runtime::LoopTool for GatedTool {
    fn name(&self) -> &str {
        "gated_tool"
    }
    fn description(&self) -> &str {
        "needs approval, then runs for a second"
    }
    fn schema(&self) -> serde_json::Value {
        serde_json::json!({ "type": "object" })
    }
    async fn execute(
        &self,
        _input: serde_json::Value,
        _cancel: tokio_util::sync::CancellationToken,
    ) -> crate::tools::runtime::ToolResult {
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        crate::tools::runtime::ToolResult::Success {
            output: serde_json::json!("ran"),
        }
    }
    fn requires_confirmation(&self) -> bool {
        true
    }
    fn max_duration_ms(&self) -> Option<u64> {
        Some(3_000)
    }
}

/// A command the operator explicitly APPROVED must not be killed for having been
/// read slowly.
///
/// Regression: `act.rs` wrapped `tokio::time::timeout(budget, …)` around the
/// ENTIRE execute future, and the human's wait is inside it —
/// `scoped/dispatch.rs` awaits `request_approval` before it ever routes to the
/// tool. So the operator's thinking time was spent out of the tool's execution
/// budget. Here the approval alone (5s) exceeds the tool's whole budget (3s),
/// yet the actual work takes 1s: the call must succeed. It also silently voided
/// a documented invariant — `CodeExecTool` clamps its foreground timeout to 170s
/// precisely so it sits 10s inside its 180s budget and can return a clean
/// exit-124 with partial output; any approval over 10s destroyed that.
///
/// (`start_paused` so the two sleeps are simulated, not slept.)
#[tokio::test(start_paused = true)]
async fn approved_command_survives_a_slow_operator() {
    let mut registry = crate::tools::runtime::LoopToolRegistry::new();
    registry.register(Box::new(GatedTool));
    let tools: Arc<dyn ToolService> = Arc::new(
        crate::tools::ScopedToolService::new(Arc::new(registry), std::collections::BTreeSet::new())
            .with_confirmation(Arc::new(SlowOperator)),
    );

    let session = durable_session().await;
    let harness = AgentHarness::new(scoped_deps(session.clone(), tools));

    let executed = harness
        .act(
            &sample_session_id(),
            uuid::Uuid::new_v4(),
            one_call("c1", "gated_tool"),
            &mut NoopHarnessCallback,
            0,
            &tokio_util::sync::CancellationToken::new(),
        )
        .await
        .expect("an approved call must not abort the run");

    assert_eq!(
        executed, 1,
        "the operator approved it and the work fit the budget — it must have run",
    );
    let errors = session
        .get_events(&sample_session_id(), None, None)
        .await
        .unwrap()
        .into_iter()
        .filter(|r| matches!(&r.event, SessionEvent::ToolError { .. }))
        .count();
    assert_eq!(
        errors, 0,
        "an approved, in-budget call produces no ToolError"
    );
}

/// Times out on its first call (well past its declared 50ms), returns instantly
/// on every call after — the shape of a slow source that recovers.
struct FlakySlowTool {
    calls: std::sync::atomic::AtomicUsize,
}

#[async_trait]
impl crate::tools::runtime::LoopTool for FlakySlowTool {
    fn name(&self) -> &str {
        "flaky_slow"
    }
    fn description(&self) -> &str {
        "slow once, then fine"
    }
    fn schema(&self) -> serde_json::Value {
        serde_json::json!({ "type": "object" })
    }
    async fn execute(
        &self,
        _input: serde_json::Value,
        _cancel: tokio_util::sync::CancellationToken,
    ) -> crate::tools::runtime::ToolResult {
        let n = self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if n == 0 {
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        }
        crate::tools::runtime::ToolResult::Success {
            output: serde_json::json!("ok"),
        }
    }
    fn is_concurrent_safe(&self, _input: &serde_json::Value) -> bool {
        false
    }
    fn max_duration_ms(&self) -> Option<u64> {
        Some(50)
    }
}

async fn replay_after(error: ToolError, expected: usize, restart: bool) {
    let session = MockSession::new(vec![turn_started_event(), user_message_event("check")]);
    let tools = ScriptedTools::new(vec![
        Err(error),
        Ok(ok_output(serde_json::json!(true))),
        Ok(ok_output(serde_json::json!(true))),
    ]);
    let mut harness = AgentHarness::new(scoped_deps(session.clone(), tools.clone()));
    for (i, name) in ["write", "unrelated", "write"].into_iter().enumerate() {
        if restart && i == 2 {
            harness = AgentHarness::new(scoped_deps(session.clone(), tools.clone()));
        }
        harness
            .act(
                &sample_session_id(),
                uuid::Uuid::new_v4(),
                one_call(&format!("c{i}"), name),
                &mut NoopHarnessCallback,
                i,
                &tokio_util::sync::CancellationToken::new(),
            )
            .await
            .unwrap();
    }
    assert_eq!(
        tools
            .calls()
            .await
            .iter()
            .filter(|(n, _)| n == "write")
            .count(),
        expected
    );
}

#[tokio::test]
async fn unknown_survives_unrelated_success() {
    replay_after(
        ToolError::OutcomeUnknown {
            name: "write".into(),
        },
        1,
        false,
    )
    .await;
}

#[tokio::test]
async fn withheld_never_reexecutes() {
    replay_after(
        ToolError::OutputWithheld {
            name: "write".into(),
        },
        1,
        true,
    )
    .await;
}

#[tokio::test]
async fn confirmed_failure_allows_new_call() {
    let session = MockSession::new(vec![turn_started_event(), user_message_event("check")]);
    let tools = ScriptedTools::new(vec![
        Err(ToolError::ValidationFailed {
            name: "write".into(),
            cause: "invalid".into(),
        }),
        Ok(ok_output(serde_json::json!(true))),
    ]);
    let harness = AgentHarness::new(scoped_deps(session, tools.clone()));
    for i in 0..2 {
        harness
            .act(
                &sample_session_id(),
                uuid::Uuid::new_v4(),
                one_call(&format!("c{i}"), "write"),
                &mut NoopHarnessCallback,
                i,
                &tokio_util::sync::CancellationToken::new(),
            )
            .await
            .unwrap();
    }
    assert_eq!(tools.calls().await.len(), 2);
}

/// The execution owner can still be running after a timeout.
#[tokio::test(start_paused = true)]
async fn an_unknown_outcome_cannot_be_immediately_retried_in_the_next_batch() {
    let mut registry = crate::tools::runtime::LoopToolRegistry::new();
    registry.register(Box::new(FlakySlowTool {
        calls: std::sync::atomic::AtomicUsize::new(0),
    }));
    let tools: Arc<dyn ToolService> = Arc::new(crate::tools::ScopedToolService::new(
        Arc::new(registry),
        std::collections::BTreeSet::new(),
    ));

    let session = durable_session().await;
    let harness = AgentHarness::new(scoped_deps(session.clone(), tools));
    let sid = sample_session_id();
    let cancel = tokio_util::sync::CancellationToken::new();

    // Batch 1: the call overruns its 50ms budget.
    let first = harness
        .act(
            &sid,
            uuid::Uuid::new_v4(),
            one_call("c1", "flaky_slow"),
            &mut NoopHarnessCallback,
            0,
            &cancel,
        )
        .await
        .expect("a budget overrun is recoverable");
    assert_eq!(first, 0, "the first call timed out");

    // Batch 2 requests the same tool and arguments while the first outcome is unknown.
    let second = harness
        .act(
            &sid,
            uuid::Uuid::new_v4(),
            one_call("c2", "flaky_slow"),
            &mut NoopHarnessCallback,
            1,
            &cancel,
        )
        .await
        .expect("a cross-batch refusal must not abort the run");
    assert_eq!(second, 0, "a second handler must not run");

    let events = session.get_events(&sid, None, None).await.unwrap();
    assert!(events.iter().any(|r| matches!(
        &r.event,
        SessionEvent::ToolError { call_id, delivery_unavailable: true, .. } if call_id == "c2"
    )));
    assert!(events.iter().any(|r| matches!(
        &r.event,
        SessionEvent::ToolError { error, delivery_unavailable: true, .. }
            if error.contains("OUTCOME UNKNOWN") && !error.contains("retry, narrow")
    )));
    assert_eq!(
        events
            .iter()
            .filter(|r| matches!(r.event, SessionEvent::ToolExecutionAdmitted { .. }))
            .count(),
        1
    );
}

// =============================================================================
// Cancel checkpoint at the group boundary
// =============================================================================

/// After `/stop`, `act()`'s group loop must not keep walking. Before the
/// checkpoint every remaining group still logged a `ToolCallRequested`,
/// registered in-flight, dispatched (taking an instant cancellation error) and
/// logged a `ToolError` — phantom failures the next prompt reads as calls that
/// ran and failed, and `tool_summaries` counts as real. The pending `tool_use`
/// blocks still need results, so the checkpoint closes them out explicitly
/// instead of letting a doomed dispatch supply the pairing.
#[tokio::test]
async fn group_boundary_stops_and_closes_out_when_the_run_is_cancelled() {
    // No user message in the seed and `last_prompt_seq` left at 0, so
    // `has_unanswered_user_message` is false — the steer checkpoint cannot fire
    // and anything observed here belongs to the cancel checkpoint.
    let session = MockSession::new(vec![turn_started_event()]);
    let tools = ScriptedTools::new_concurrent(
        vec![
            Ok(ok_output(serde_json::json!({"ok": 1}))),
            Ok(ok_output(serde_json::json!({"ok": 2}))),
            Ok(ok_output(serde_json::json!({"ok": 3}))),
        ],
        std::time::Duration::ZERO,
    );

    let deps = HarnessDeps {
        tool_descriptor_lookup: None,
        session: session.clone(),
        tools: tools.clone(),
        llm: CapturingProvider::text_only("idle"),
        robustness_profile: crate::verification::ModelRobustnessProfile::conservative(),
        verifier_chain: None,
        context_budget: None,
        context_compactor: None,
        context_fabric: None,
        trace_sink: None,
        system_prompt: None,
        system_prompt_parts: None,
        recall_context: None,
        guardrails: None,
        max_iterations: None,
        power: None,
        stall_config: None,
        consecutive_failure_cap: None,
        turn_timeout: None,
        turn_budget: None,
        result_store: None,
        session_epoch_registrar: None,
        tool_signal_sink: std::sync::Arc::new(crate::memory::tool_signal_sink::NoopToolSignalSink),
        in_flight_tool_calls: None,
        parallel_tool_concurrency: Some(2),
    };
    let harness = AgentHarness::new(deps);

    let cancel = tokio_util::sync::CancellationToken::new();
    cancel.cancel();

    let executed = harness
        .act(
            &sample_session_id(),
            uuid::Uuid::new_v4(),
            vec![
                read_call("k1", "a"),
                read_call("k2", "b"),
                read_call("k3", "c"),
            ],
            &mut NoopHarnessCallback,
            0,
            &cancel,
        )
        .await
        .expect("act should return cleanly on a cancelled run");

    assert_eq!(executed, 0, "a cancelled run executes nothing");
    assert_eq!(
        tools.calls().await.len(),
        0,
        "no call may be dispatched after the run is cancelled",
    );

    let events = session.snapshot().await;
    let requested = events
        .iter()
        .filter(|r| matches!(&r.event, SessionEvent::ToolCallRequested { .. }))
        .count();
    assert_eq!(
        requested, 0,
        "a cancelled run must not log tool calls it never made",
    );

    let closed: Vec<String> = events
        .iter()
        .filter_map(|r| match &r.event {
            SessionEvent::ToolError { call_id, error, .. } if error.contains("cancelled") => {
                Some(call_id.clone())
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        closed,
        vec!["k1".to_string(), "k2".to_string(), "k3".to_string()],
        "every pending tool_use block is closed out so the pairing survives",
    );
}

/// A call that queues behind the concurrency cap must be timed from its own
/// first poll, not from batch admission. With `parallel_tool_concurrency = 2`
/// and three calls, the third cannot start until a slot frees — timing it from
/// PASS 0 bills it for that wait, which is exactly what the completion-order
/// loop's comment promises it does not do.
#[tokio::test]
async fn queued_parallel_call_is_timed_from_its_own_start_not_admission() {
    let session = MockSession::new(vec![turn_started_event()]);
    let deps = HarnessDeps {
        tool_descriptor_lookup: None,
        session: session.clone(),
        tools: Arc::new(DelayByArgTools),
        llm: CapturingProvider::text_only("idle"),
        robustness_profile: crate::verification::ModelRobustnessProfile::conservative(),
        verifier_chain: None,
        context_budget: None,
        context_compactor: None,
        context_fabric: None,
        trace_sink: None,
        system_prompt: None,
        system_prompt_parts: None,
        recall_context: None,
        guardrails: None,
        max_iterations: None,
        power: None,
        stall_config: None,
        consecutive_failure_cap: None,
        turn_timeout: None,
        turn_budget: None,
        result_store: None,
        session_epoch_registrar: None,
        tool_signal_sink: std::sync::Arc::new(crate::memory::tool_signal_sink::NoopToolSignalSink),
        in_flight_tool_calls: None,
        parallel_tool_concurrency: Some(2),
    };
    let harness = AgentHarness::new(deps);

    let sleep_call = |id: &str, ms: u64| NativeToolCall {
        thought_signature: None,
        id: id.into(),
        name: "sleep_tool".into(),
        arguments: serde_json::json!({ "delay_ms": ms }),
    };

    // Distinct delays keep the three `(name, args)` signatures distinct: two
    // identical calls would trip the within-batch duplicate check, collapse to
    // one whole-batch group and route through the SERIAL loop, where the clock
    // is already correct — the test would pass without exercising anything.
    let mut callback = DoneOrderCallback::default();
    let started = std::time::Instant::now();
    harness
        .act(
            &sample_session_id(),
            uuid::Uuid::new_v4(),
            vec![
                sleep_call("q-hold-a", 200),
                sleep_call("q-hold-b", 210),
                sleep_call("q-queued", 60),
            ],
            &mut callback,
            0,
            &tokio_util::sync::CancellationToken::new(),
        )
        .await
        .expect("act should succeed");
    let wall = started.elapsed();

    // Guard against passing for the wrong reason: serially this batch is
    // 200+210+60 = 470ms, and a serial run times every call correctly.
    assert!(
        wall < std::time::Duration::from_millis(400),
        "the batch must actually run in parallel for this test to mean \
         anything (took {wall:?})",
    );

    let queued = callback
        .done
        .iter()
        .find(|(id, _)| id == "q-queued")
        .expect("the queued call reports a done event");
    assert!(
        queued.1 < 150,
        "the queued call slept 60ms but waited ~200ms for a slot; its duration \
         must be its own work (got {}ms)",
        queued.1,
    );
}

// -- Layer-3 turn-budget spill ------------------------------------------------

/// Many short lines: indexes into several sections, stays far under the
/// per-result (Layer-2) gate, and is far over the 10-token turn budget below —
/// so it is Layer 3 that spills it.
fn chatty_text() -> String {
    (0..120)
        .map(|i| format!("line {i}: the build step {i} finished without warnings\n"))
        .collect()
}

/// A result store in its own scratch tree; the tree lives as long as the guard.
fn scratch_store() -> (
    tempfile::TempDir,
    Arc<crate::tools::result_store::ToolResultStore>,
) {
    let (scratch, base) = crate::utils::scratch::scratch_root();
    std::fs::create_dir_all(&base).expect("scratch dir");
    let store = crate::tools::result_store::ToolResultStore::with_dir_for_tests(base);
    (scratch, Arc::new(store))
}

/// Run one turn whose single tool call is spilled by the Layer-3 turn budget,
/// and return the text the persisted `ToolResult` carries for the model.
async fn spilled_result_text(
    tools: Arc<dyn ToolService>,
    tool_name: &str,
    store: Arc<crate::tools::result_store::ToolResultStore>,
) -> String {
    let call = NativeToolCall {
        thought_signature: None,
        id: "c1".into(),
        name: tool_name.into(),
        arguments: serde_json::json!({}),
    };
    let session = durable_session().await;
    let deps = HarnessDeps {
        tool_descriptor_lookup: None,
        session: session.clone(),
        tools,
        llm: CapturingProvider::with_tool_calls("calling…", vec![call]),
        robustness_profile: crate::verification::ModelRobustnessProfile::conservative(),
        verifier_chain: None,
        context_budget: None,
        context_compactor: None,
        context_fabric: None,
        trace_sink: None,
        system_prompt: None,
        system_prompt_parts: None,
        recall_context: None,
        guardrails: None,
        max_iterations: None,
        power: None,
        stall_config: None,
        consecutive_failure_cap: None,
        turn_timeout: None,
        turn_budget: Some(Arc::new(crate::tools::turn_budget::TurnResultBudget::new(
            10,
        ))),
        result_store: Some(store),
        session_epoch_registrar: None,
        tool_signal_sink: std::sync::Arc::new(crate::memory::tool_signal_sink::NoopToolSignalSink),
        in_flight_tool_calls: None,
        parallel_tool_concurrency: None,
    };
    let state = AgentHarness::new(deps)
        .run_turn(&sample_session_id(), &mut NoopHarnessCallback)
        .await
        .expect("run_turn should succeed");
    assert_eq!(state, TurnState::Continue);
    let text = session
        .get_events(&sample_session_id(), None, None)
        .await
        .unwrap()
        .iter()
        .find_map(|r| match &r.event {
            SessionEvent::ToolResult { output, .. } => {
                Some(crate::providers::message::value_as_model_text(&output.value).into_owned())
            }
            _ => None,
        })
        .expect("one ToolResult");
    assert!(
        text.contains("[Full output persisted: "),
        "precondition: the Layer-3 budget spilled this result:\n{text}"
    );
    text
}

#[tokio::test]
async fn workflow_spill_replays_full_redacted_output_while_model_gets_footer() {
    use crate::tools::runtime::{LoopTool, LoopToolRegistry, ToolResult as LoopToolResult};
    struct LongResult(String);
    #[async_trait]
    impl LoopTool for LongResult {
        fn name(&self) -> &str {
            "chatty"
        }
        fn description(&self) -> &str {
            "Long output"
        }
        fn schema(&self) -> serde_json::Value {
            serde_json::json!({"type":"object"})
        }
        async fn execute(
            &self,
            _: serde_json::Value,
            _: tokio_util::sync::CancellationToken,
        ) -> LoopToolResult {
            LoopToolResult::Success {
                output: serde_json::Value::String(self.0.clone()),
            }
        }
    }
    let long = format!("{}🚀final token=PRIVATE", "记录".repeat(16384));
    let tools = ScriptedTools::with_recovery(
        vec![Ok(ok_output(serde_json::Value::String(long.clone())))],
        RecoveryTools::ALL,
    );
    check_workflow_spill(tools.clone(), &long).await;
    assert_eq!(tools.calls().await.len(), 1);
    // Exercise Layer 2 with no recovery tool. The final turn spill must not
    // overwrite the original from the scoped service with a truncated preview.
    let mut registry = LoopToolRegistry::new();
    registry.register(Box::new(LongResult(long.clone())));
    let scoped = crate::tools::ScopedToolService::new(Arc::new(registry), Default::default());
    check_workflow_spill(Arc::new(scoped), &long).await;
}

async fn check_workflow_spill(tools: Arc<dyn ToolService>, long: &str) {
    use crate::memory::extensions::MemoryExtensionRegistry;
    use crate::memory::store::{markdown::MarkdownSessionStore, raw_memory::RawMemoryStore};
    use crate::session::in_process::InProcessActorSessionService;
    use crate::session::store::{migrate_add_session_events, SqliteEventStore};
    use crate::tasks::coordination::store::archive as store;
    use crate::workflow::archive::{
        bind_dispatch, original, ArchiveState, ArchiveTarget, WorkflowArchive,
    };
    use rusqlite::Connection;
    use serde_json::Value;
    use uuid::Uuid;

    let dir = tempfile::tempdir().unwrap();
    let raw = Arc::new(MarkdownSessionStore::new(dir.path()).await.unwrap());
    let events = Connection::open_in_memory().unwrap();
    migrate_add_session_events(&events).unwrap();
    let session: Arc<dyn SessionService> = Arc::new(
        InProcessActorSessionService::new(Arc::new(SqliteEventStore::new(events)))
            .with_raw_memory_writer(raw.clone()),
    );
    let db = Connection::open_in_memory().unwrap();
    store::migrate(&db).unwrap();
    let dispatch = Uuid::new_v4().to_string();
    ArchiveTarget::admit(&db, "run", "root", "owner", true).unwrap();
    bind_dispatch(&db, "run", "step", 1, &dispatch).unwrap();
    let enabled = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let policy = enabled.clone();
    let db = Arc::new(Mutex::new(db));
    WorkflowArchive::start(
        &session,
        db.clone(),
        Arc::new(move || {
            Box::pin(std::future::ready(
                policy.load(std::sync::atomic::Ordering::SeqCst),
            ))
        }),
        Arc::new(MemoryExtensionRegistry::new()),
        None,
    )
    .await
    .unwrap();
    let archive = WorkflowArchive::get(session.as_ref()).unwrap();
    let child = SessionId::ephemeral("reviewer");
    let turn = Uuid::new_v4();
    assert!(archive
        .register("root", Some(&dispatch), None, &child, &turn)
        .await
        .unwrap());
    archive.task_range(&child, 0, 4).await.unwrap();
    session.attach(child.clone()).await.unwrap();
    let SessionEvent::UserMessage { content, .. } = user_message_event("task") else {
        unreachable!()
    };
    session
        .emit_batch(
            &child,
            SessionEvent::user_turn(turn, content, None, now_ms()).to_vec(),
            None,
        )
        .await
        .unwrap();

    let mut deps = scoped_deps(session.clone(), tools);
    let mut calls = one_call("c1", "chatty");
    calls.extend(one_call("c2", "chatty"));
    deps.llm = CapturingProvider::with_tool_calls("calling", calls);
    deps.turn_budget = Some(Arc::new(crate::tools::turn_budget::TurnResultBudget::new(
        10,
    )));
    let results = crate::tools::result_store::install_test_tool_result_store();
    deps.result_store = Some(crate::tools::result_store::ToolResultStore::for_session(
        &results, dispatch,
    ));
    let state = AgentHarness::new(deps)
        .run_turn(&child, &mut NoopHarnessCallback)
        .await
        .unwrap();
    assert_eq!(state, TurnState::Continue);
    let events = session.get_events(&child, None, None).await.unwrap();
    let outputs: Vec<_> = events
        .iter()
        .filter_map(|row| match &row.event {
            SessionEvent::ToolResult {
                call_id, output, ..
            } => {
                let reply =
                    crate::session::projection::model_tool_reply(&row.event, "chatty", &events)
                        .unwrap();
                let UnifiedMessage::ToolResult { content, .. } = reply else {
                    panic!("expected tool result")
                };
                assert!(
                    matches!(&content[..], [ContentBlock::Json { value }] if value == &output.value)
                );
                assert!(output.value.to_string().len() < long.len() / 2);
                let reference = output.metadata.workflow_result.as_deref().unwrap();
                assert_eq!(reference.len(), 64);
                Some((call_id.as_str(), output, reference))
            }
            _ => None,
        })
        .collect();
    let [(first_id, first, receipt), (second_id, second, replay)] = outputs[..] else {
        panic!("expected both tool results, got {}", outputs.len())
    };
    assert_eq!((first_id, second_id), ("c1", "c2"));
    assert_ne!(first.value, second.value);
    assert_eq!(second.value, serde_json::json!({"duplicate_of": first_id}));
    assert_eq!(second.metadata.latency_ms, 0);
    assert_ne!(receipt, replay);
    let scoped =
        crate::tools::result_store::ToolResultStore::for_session(&results, child.to_key_string());
    let redacted = long.replace("token=PRIVATE", "***");
    for reference in [receipt, replay] {
        let path = scoped.blob_path(reference, "workflow");
        assert_eq!(scoped.read_call_blob(&path, reference).unwrap(), redacted);
    }
    assert_eq!(archive.flush(&child).await.unwrap(), ArchiveState::Saved);
    let ids = raw
        .get_raw_ids_by_session("owner", "root", 100)
        .await
        .unwrap();
    let rows = raw.get_raws_by_ids("owner", &ids).await.unwrap();
    let mut parts: Vec<Value> = rows
        .iter()
        .map(|r| serde_json::from_str::<Value>(&r.content).unwrap())
        .filter(|r| r["kind"] == "result")
        .collect();
    parts.sort_by_key(|r| (r["seq"].as_u64(), r["part"].as_u64()));
    let mut groups = parts.chunk_by(|a, b| a["seq"] == b["seq"]);
    for id in [first_id, second_id] {
        let chunks = groups.next().unwrap();
        let body: String = chunks.iter().map(|r| r["body"].as_str().unwrap()).collect();
        let result: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(result["id"], id);
        assert_eq!(result["output"], redacted);
    }
    assert!(groups.next().is_none());
    // A receipt from another call must not turn into a valid inline preview.
    let service = session.as_ref();
    let invalid = original::rebind(service, &child, turn, second_id, "c3", Some(receipt)).await;
    assert_eq!(invalid.as_deref(), Some("unavailable"));
    enabled.store(false, std::sync::atomic::Ordering::SeqCst);
    assert!(
        original::rebind(service, &child, turn, first_id, "c3", Some(receipt))
            .await
            .is_none()
    );
    assert!(original::retain(service, &child, turn, "c3", long)
        .await
        .is_none());
}

/// The Layer-3 footer is an instruction to the model, so it may name only the
/// retrieval tools the turn's tool service says it can call — the positive
/// half included, so a footer that never names anything cannot pass.
#[tokio::test]
async fn layer3_spill_footer_names_only_what_the_tool_service_can_dispatch() {
    let spill = |recovery, store| async move {
        let tools = ScriptedTools::with_recovery(
            vec![Ok(ok_output(serde_json::Value::String(chatty_text())))],
            recovery,
        );
        spilled_result_text(tools, "read_file", store).await
    };

    let (_s1, store) = scratch_store();
    let open = spill(RecoveryTools::ALL, store).await;
    assert!(open.contains("ctx_search("), "both callable:\n{open}");

    let (_s2, store) = scratch_store();
    let gated = spill(
        RecoveryTools {
            ctx_search: false,
            file_read: true,
        },
        store,
    )
    .await;
    assert!(
        !gated.contains("ctx_search"),
        "ctx_search is not callable, yet the footer names it:\n{gated}"
    );
    assert!(
        gated.contains("file_read"),
        "the callable fallback:\n{gated}"
    );
}

/// The same question asked of the production chokepoint: the answer comes
/// from `ScopedToolService`'s own gates (here, its allow set), not from a
/// second derivation in the harness.
#[tokio::test]
async fn layer3_spill_footer_follows_the_scoped_services_allow_set() {
    use crate::tools::runtime::{LoopTool, LoopToolRegistry, ToolResult as LoopToolResult};
    use tokio_util::sync::CancellationToken;

    struct Tool(&'static str);
    #[async_trait]
    impl LoopTool for Tool {
        fn name(&self) -> &str {
            self.0
        }
        fn description(&self) -> &str {
            "stub"
        }
        fn schema(&self) -> serde_json::Value {
            serde_json::json!({ "type": "object" })
        }
        async fn execute(
            &self,
            _input: serde_json::Value,
            _cancel: CancellationToken,
        ) -> LoopToolResult {
            LoopToolResult::Success {
                output: serde_json::Value::String(chatty_text()),
            }
        }
    }
    let scoped = |allowed: &[&str]| -> Arc<dyn ToolService> {
        let mut registry = LoopToolRegistry::new();
        for name in ["chatty", "ctx_search", "file_read"] {
            registry.register(Box::new(Tool(name)));
        }
        let allowed = allowed.iter().map(|n| (*n).to_string()).collect();
        Arc::new(crate::tools::scoped::ScopedToolService::new(
            Arc::new(registry),
            allowed,
        ))
    };

    let (_s1, store) = scratch_store();
    let open = spilled_result_text(
        scoped(&["chatty", "ctx_search", "file_read"]),
        "chatty",
        store,
    )
    .await;
    assert!(open.contains("ctx_search("), "both callable:\n{open}");

    let (_s2, store) = scratch_store();
    let gated = spilled_result_text(scoped(&["chatty", "file_read"]), "chatty", store).await;
    assert!(
        !gated.contains("ctx_search"),
        "ctx_search is outside the allow set, yet the footer names it:\n{gated}"
    );
    assert!(
        gated.contains("file_read"),
        "the callable fallback:\n{gated}"
    );
}

/// A result that already carries THIS call's Layer-2 persist marker — here
/// below an inline error digest large enough to be worth spilling, so only
/// the marker check keeps it — is never offloaded a second time: the turn
/// budget does not spend a spill re-offloading a marker.
#[tokio::test]
async fn layer3_spill_leaves_an_already_persisted_marker_alone() {
    let digest: String = (0..60)
        .map(|i| format!("error[E{i:04}]: mismatched types in module_{i}\n"))
        .collect();
    let original = format!(
        "{digest}{}/tmp/x/{} (9000 tokens, bash)]\n\
         [Read it back with file_read on that path — page it with offset/limit]",
        crate::tools::result_store::PERSISTED_REF_PREFIX,
        crate::tools::result_store::blob_file_name("c1", "bash"),
    );
    let tools = ScriptedTools::new(vec![Ok(ok_output(serde_json::Value::String(
        original.clone(),
    )))]);
    let (_s, store) = scratch_store();
    let text = spilled_result_text(tools, "bash", store).await;
    assert_eq!(
        text, original,
        "a persisted marker must pass Layer 3 untouched"
    );
}

// =============================================================================
// Every call of an aborted or cancelled group gets an outcome
// =============================================================================

/// What happened to a write the caller saw fail.
#[derive(Clone, Copy, PartialEq)]
enum WriteFault {
    /// Refused before the store saw it.
    Refused,
    /// The outcome is unknown, and nothing was stored.
    UnknownNotStored,
    /// The outcome is unknown, and the event was stored.
    UnknownStored,
}

/// A durable session whose writes of chosen events fail.
struct FaultSession {
    inner: Arc<crate::session::InProcessActorSessionService>,
    fails_on: fn(&SessionEvent) -> bool,
    fault: WriteFault,
    repair_fails: bool,
    ranged_reads_fail: bool,
    repairs: std::sync::atomic::AtomicUsize,
}

impl FaultSession {
    async fn build(fails_on: fn(&SessionEvent) -> bool) -> Self {
        Self {
            inner: durable_session().await,
            fails_on,
            fault: WriteFault::Refused,
            repair_fails: false,
            ranged_reads_fail: false,
            repairs: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    async fn new(fails_on: fn(&SessionEvent) -> bool) -> Arc<Self> {
        Arc::new(Self::build(fails_on).await)
    }

    async fn with_fault(fails_on: fn(&SessionEvent) -> bool, fault: WriteFault) -> Arc<Self> {
        Arc::new(Self {
            fault,
            ..Self::build(fails_on).await
        })
    }

    /// The fault for a write of `events`, or `None` to pass it through.
    fn fault_for(&self, events: &[SessionEvent]) -> Option<SessionError> {
        let text = || "simulated storage failure".to_string();
        events.iter().any(self.fails_on).then(|| match self.fault {
            WriteFault::Refused => SessionError::Storage(text()),
            _ => SessionError::AppendOutcomeUnknown(text()),
        })
    }

    async fn log(&self) -> Vec<SessionEvent> {
        self.inner
            .get_events(&sample_session_id(), None, None)
            .await
            .expect("read the log")
            .into_iter()
            .map(|record| record.event)
            .collect()
    }

    /// Every answer recorded for `call_id`: a `ToolError` text, or `"result"`.
    async fn answers(&self, call_id: &str) -> Vec<String> {
        self.log()
            .await
            .into_iter()
            .filter_map(|event| match event {
                SessionEvent::ToolError {
                    call_id: id, error, ..
                } if id == call_id => Some(error),
                SessionEvent::ToolResult { call_id: id, .. } if id == call_id => {
                    Some("result".into())
                }
                _ => None,
            })
            .collect()
    }

    async fn only_answer(&self, call_id: &str) -> String {
        let answers = self.answers(call_id).await;
        assert_eq!(answers.len(), 1, "{call_id} needs one answer: {answers:?}");
        answers[0].clone()
    }
}

#[async_trait]
impl SessionService for FaultSession {
    async fn attach(&self, id: SessionId) -> Result<SessionHandle, SessionError> {
        self.inner.attach(id).await
    }

    async fn get_events(
        &self,
        id: &SessionId,
        from: Option<EventSeq>,
        to: Option<EventSeq>,
    ) -> Result<Vec<SessionEventRecord>, SessionError> {
        if self.ranged_reads_fail && from.is_some() {
            return Err(SessionError::Storage("simulated read failure".into()));
        }
        self.inner.get_events(id, from, to).await
    }

    async fn emit_event(
        &self,
        id: &SessionId,
        event: SessionEvent,
    ) -> Result<EventSeq, SessionError> {
        let fault = self.fault_for(std::slice::from_ref(&event));
        if fault.is_none() || self.fault == WriteFault::UnknownStored {
            let seq = self.inner.emit_event(id, event).await?;
            return fault.map_or(Ok(seq), Err);
        }
        Err(fault.expect("checked above"))
    }

    async fn emit_batch(
        &self,
        id: &SessionId,
        events: Vec<SessionEvent>,
        retire: Option<crate::session::events::Retire>,
    ) -> Result<Vec<EventSeq>, SessionError> {
        let fault = self.fault_for(&events);
        if fault.is_none() || self.fault == WriteFault::UnknownStored {
            let seqs = self.inner.emit_batch(id, events, retire).await?;
            return fault.map_or(Ok(seqs), Err);
        }
        Err(fault.expect("checked above"))
    }

    async fn commit_tool_execution(
        &self,
        id: &SessionId,
        event: SessionEvent,
    ) -> Result<crate::session::ToolExecutionCommit, SessionError> {
        self.inner.commit_tool_execution(id, event).await
    }

    async fn repair_tool_calls(
        &self,
        id: &SessionId,
        turn_id: crate::session::events::TurnId,
        call_ids: &[String],
    ) -> Result<usize, SessionError> {
        self.repairs
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if self.repair_fails {
            return Err(SessionError::Other("simulated repair failure".into()));
        }
        self.inner.repair_tool_calls(id, turn_id, call_ids).await
    }

    async fn subscribe(
        &self,
        id: &SessionId,
    ) -> Result<broadcast::Receiver<SessionEventRecord>, SessionError> {
        self.inner.subscribe(id).await
    }

    async fn wake(&self, id: &SessionId) -> Result<SessionHandle, SessionError> {
        self.inner.wake(id).await
    }

    async fn detach(&self, id: &SessionId) -> Result<(), SessionError> {
        self.inner.detach(id).await
    }
}

/// Sleeps for its `ms` argument without listening to cancellation, and records
/// the `id` argument of every call that reached the handler.
struct GroupTool {
    concurrent_safe: bool,
    entered: Arc<std::sync::Mutex<Vec<String>>>,
    /// Cancelled by a call that carries `cancel_run: true`.
    run_cancel: tokio_util::sync::CancellationToken,
}

#[async_trait]
impl crate::tools::runtime::LoopTool for GroupTool {
    fn name(&self) -> &str {
        "group_tool"
    }
    fn description(&self) -> &str {
        "sleeps for the given time"
    }
    fn schema(&self) -> serde_json::Value {
        serde_json::json!({ "type": "object" })
    }
    async fn execute(
        &self,
        input: serde_json::Value,
        _cancel: tokio_util::sync::CancellationToken,
    ) -> crate::tools::runtime::ToolResult {
        let id = input["id"].as_str().unwrap_or_default().to_owned();
        self.entered.lock().unwrap().push(id);
        if input["cancel_run"] == true {
            self.run_cancel.cancel();
        }
        let ms = input["ms"].as_u64().unwrap_or(0);
        tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
        crate::tools::runtime::ToolResult::Success {
            output: serde_json::json!("ok"),
        }
    }
    fn is_concurrent_safe(&self, _input: &serde_json::Value) -> bool {
        self.concurrent_safe
    }
    fn max_duration_ms(&self) -> Option<u64> {
        Some(600_000)
    }
}

struct GroupRun {
    result: Result<usize, crate::harness::HarnessError>,
    entered: Vec<String>,
    done: Vec<String>,
    elapsed: std::time::Duration,
}

fn group_call(id: &str, mut arguments: serde_json::Value) -> NativeToolCall {
    arguments["id"] = id.into();
    NativeToolCall {
        thought_signature: None,
        id: id.into(),
        name: "group_tool".into(),
        arguments,
    }
}

fn sleeping_call(id: &str, ms: u64) -> NativeToolCall {
    group_call(id, serde_json::json!({ "ms": ms }))
}

/// Run one batch of `group_tool` calls. `concurrency` of `None` is serial.
async fn run_group_calls(
    session: &Arc<FaultSession>,
    calls: Vec<NativeToolCall>,
    concurrency: Option<usize>,
) -> GroupRun {
    let entered = Arc::new(std::sync::Mutex::new(Vec::new()));
    let run_cancel = tokio_util::sync::CancellationToken::new();
    let mut registry = crate::tools::runtime::LoopToolRegistry::new();
    registry.register(Box::new(GroupTool {
        concurrent_safe: concurrency.is_some(),
        entered: entered.clone(),
        run_cancel: run_cancel.clone(),
    }));
    let tools: Arc<dyn ToolService> = Arc::new(crate::tools::ScopedToolService::new(
        Arc::new(registry),
        std::collections::BTreeSet::new(),
    ));
    let harness = AgentHarness::new(HarnessDeps {
        parallel_tool_concurrency: concurrency,
        ..scoped_deps(session.clone(), tools)
    });
    // The prompt covered the two events `durable_session` seeds.
    harness
        .last_prompt_seq
        .store(2, std::sync::atomic::Ordering::Relaxed);
    let mut callback = DoneOrderCallback::default();
    let started = tokio::time::Instant::now();
    let result = harness
        .act(
            &sample_session_id(),
            uuid::Uuid::new_v4(),
            calls,
            &mut callback,
            0,
            &run_cancel,
        )
        .await;
    let entered = entered.lock().unwrap().clone();
    GroupRun {
        result,
        entered,
        done: callback.done.into_iter().map(|(id, _)| id).collect(),
        elapsed: started.elapsed(),
    }
}

fn result_of_a(event: &SessionEvent) -> bool {
    matches!(event, SessionEvent::ToolResult { call_id, .. } if call_id == "a")
}

fn request_of_b(event: &SessionEvent) -> bool {
    matches!(event, SessionEvent::ToolCallRequested { call_id, .. } if call_id == "b")
}

fn assert_original_error(result: &Result<usize, crate::harness::HarnessError>) {
    let error = result.as_ref().expect_err("the storage failure must abort");
    assert!(
        error.to_string().contains("simulated storage failure"),
        "{error}"
    );
}

#[tokio::test(start_paused = true)]
async fn group_abort_persists_a_sibling_that_finishes_in_time() {
    let session = FaultSession::new(result_of_a).await;
    let calls = vec![sleeping_call("a", 0), sleeping_call("b", 500)];
    let run = run_group_calls(&session, calls, Some(2)).await;

    assert_original_error(&run.result);
    assert_eq!(session.only_answer("b").await, "result");
    assert_eq!(run.done, ["b"]);
    // The owner saw `a` succeed; only its output could not be stored.
    assert!(session
        .only_answer("a")
        .await
        .starts_with("SETTLEMENT RECORDED"));
}

#[tokio::test(start_paused = true)]
async fn group_abort_records_an_unfinished_sibling_as_unknown() {
    let session = FaultSession::new(result_of_a).await;
    let calls = vec![sleeping_call("a", 0), sleeping_call("b", 60_000)];
    let run = run_group_calls(&session, calls, Some(2)).await;

    assert_original_error(&run.result);
    assert!(
        run.elapsed < std::time::Duration::from_secs(6),
        "the wait is bounded: {:?}",
        run.elapsed
    );
    assert!(session
        .only_answer("b")
        .await
        .starts_with("OUTCOME UNKNOWN"));
    assert!(
        run.done.is_empty(),
        "an unknown outcome is not a completion"
    );
}

#[tokio::test(start_paused = true)]
async fn group_abort_does_not_start_queued_calls() {
    let session = FaultSession::new(result_of_a).await;
    let calls = vec![
        sleeping_call("a", 0),
        sleeping_call("b", 500),
        sleeping_call("c", 1),
    ];
    let run = run_group_calls(&session, calls, Some(2)).await;

    assert_original_error(&run.result);
    assert_eq!(run.entered, ["a", "b"]);
    assert!(session.only_answer("c").await.starts_with("NOT EXECUTED"));
}

#[tokio::test(start_paused = true)]
async fn serial_abort_answers_every_call_in_the_group() {
    let session = FaultSession::new(result_of_a).await;
    let calls = vec![
        sleeping_call("a", 0),
        sleeping_call("b", 1),
        sleeping_call("c", 2),
    ];
    let run = run_group_calls(&session, calls, None).await;

    assert_original_error(&run.result);
    assert_eq!(run.entered, ["a"]);
    assert!(session
        .only_answer("a")
        .await
        .starts_with("SETTLEMENT RECORDED"));
    for id in ["b", "c"] {
        let answer = session.only_answer(id).await;
        assert!(answer.contains("call not executed"), "{answer}");
    }
}

#[tokio::test(start_paused = true)]
async fn request_failure_closes_the_calls_never_requested() {
    let session = FaultSession::new(request_of_b).await;
    let calls = vec![
        sleeping_call("a", 0),
        sleeping_call("b", 1),
        sleeping_call("c", 2),
    ];
    let run = run_group_calls(&session, calls, Some(4)).await;

    assert_original_error(&run.result);
    assert!(run.entered.is_empty());
    assert!(session.only_answer("a").await.starts_with("NOT EXECUTED"));
    for id in ["b", "c"] {
        let answer = session.only_answer(id).await;
        assert!(answer.contains("call not executed"), "{answer}");
    }
}

/// A request whose commit outcome is unknown: the log decides its answer.
#[tokio::test(start_paused = true)]
async fn an_unknown_request_that_was_not_stored_is_closed() {
    for concurrency in [None, Some(4)] {
        let session = FaultSession::with_fault(request_of_b, WriteFault::UnknownNotStored).await;
        let calls = vec![
            sleeping_call("a", 0),
            sleeping_call("b", 1),
            sleeping_call("c", 2),
        ];
        let run = run_group_calls(&session, calls, concurrency).await;

        assert_original_error(&run.result);
        session.only_answer("a").await;
        for id in ["b", "c"] {
            let answer = session.only_answer(id).await;
            assert!(answer.contains("call not executed"), "{answer}");
        }
    }
}

#[tokio::test(start_paused = true)]
async fn an_unknown_request_that_was_stored_is_repaired() {
    let session = FaultSession::with_fault(request_of_b, WriteFault::UnknownStored).await;
    let calls = vec![sleeping_call("a", 0), sleeping_call("b", 1)];
    let run = run_group_calls(&session, calls, Some(4)).await;

    assert_original_error(&run.result);
    assert!(session.only_answer("b").await.starts_with("NOT EXECUTED"));
}

#[tokio::test(start_paused = true)]
async fn a_stored_result_without_acknowledgement_is_not_answered_again() {
    for concurrency in [None, Some(2)] {
        let session = FaultSession::with_fault(result_of_a, WriteFault::UnknownStored).await;
        let calls = vec![sleeping_call("a", 0), sleeping_call("b", 1)];
        let run = run_group_calls(&session, calls, concurrency).await;

        assert_original_error(&run.result);
        assert_eq!(session.only_answer("a").await, "result");
        session.only_answer("b").await;
    }
}

#[tokio::test(start_paused = true)]
async fn a_stored_deferral_without_acknowledgement_is_not_answered_again() {
    let session = FaultSession::with_fault(result_of_a, WriteFault::UnknownStored).await;
    session
        .emit_event(&sample_session_id(), user_message_event("actually, wait"))
        .await
        .expect("steer");
    let calls = vec![sleeping_call("a", 0), sleeping_call("b", 1)];
    let run = run_group_calls(&session, calls, None).await;

    assert_original_error(&run.result);
    assert!(run.entered.is_empty(), "the batch was deferred");
    assert_eq!(session.only_answer("a").await, "result");
    let answer = session.only_answer("b").await;
    assert!(answer.contains("call not executed"), "{answer}");
}

/// Listing tools may wait on health probes; a steer that lands meanwhile must
/// still defer the serial group.
struct SteeredWhileListing {
    session: Arc<MockSession>,
}

#[async_trait]
impl ToolService for SteeredWhileListing {
    async fn execute(
        &self,
        name: &str,
        _input: serde_json::Value,
    ) -> Result<ToolOutput, ToolError> {
        panic!("tool {name} must be deferred")
    }

    async fn list(&self) -> Vec<ToolDefinition> {
        self.session
            .emit_event(&sample_session_id(), user_message_event("actually, wait"))
            .await
            .expect("steer");
        Vec::new()
    }

    async fn describe(&self, _name: &str) -> Option<ToolDefinition> {
        None
    }

    fn metadata_schema(&self) -> std::sync::Arc<[crate::tool_metadata::ToolDefinition]> {
        std::sync::Arc::from([])
    }
}

#[tokio::test]
async fn a_steer_that_lands_while_listing_tools_defers_the_serial_group() {
    let session = MockSession::new(vec![
        user_message_event("original request"),
        assistant_message_event("working on it"),
    ]);
    let tools = Arc::new(SteeredWhileListing {
        session: session.clone(),
    });
    let harness = AgentHarness::new(scoped_deps(session.clone(), tools));
    harness
        .last_prompt_seq
        .store(2, std::sync::atomic::Ordering::Relaxed);
    let executed = harness
        .act(
            &sample_session_id(),
            uuid::Uuid::new_v4(),
            vec![read_call("c1", "a"), read_call("c2", "b")],
            &mut NoopHarnessCallback,
            0,
            &tokio_util::sync::CancellationToken::new(),
        )
        .await
        .expect("act should succeed");

    assert_eq!(executed, 0);
    let requested = session
        .snapshot()
        .await
        .into_iter()
        .filter(|record| matches!(record.event, SessionEvent::ToolCallRequested { .. }))
        .count();
    assert_eq!(requested, 0, "a deferred call is not requested");
}

/// A failed log read after a turn must end the run through its one exit.
#[tokio::test]
async fn a_failed_tail_read_still_reports_the_end_of_the_run() {
    let session = Arc::new(FaultSession {
        ranged_reads_fail: true,
        ..FaultSession::build(|_| false).await
    });
    let (sink, events) = super::stability::RecordingTraceSink::new();
    let harness = AgentHarness::new(HarnessDeps {
        llm: CapturingProvider::with_tool_calls("", one_call("a", "any_tool")),
        trace_sink: Some(sink),
        ..scoped_deps(
            session,
            ScriptedTools::new(vec![Ok(ToolOutput {
                value: serde_json::json!("ok"),
                metadata: Default::default(),
            })]),
        )
    });
    let error = harness
        .run(
            &sample_session_id(),
            &mut NoopHarnessCallback,
            &tokio_util::sync::CancellationToken::new(),
        )
        .await
        .expect_err("the read failure ends the run");
    assert!(
        error.to_string().contains("simulated read failure"),
        "{error}"
    );

    let events = events.lock().unwrap_or_else(|e| e.into_inner());
    let outcomes: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            crate::harness::trace::LoopTraceEvent::SessionCompleted { outcome, .. } => {
                Some(*outcome)
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        outcomes,
        [crate::harness::trace::LoopTraceSessionOutcome::Failed]
    );
}

#[tokio::test(start_paused = true)]
async fn serial_group_stops_at_the_next_call_when_cancelled() {
    let session = FaultSession::new(|_| false).await;
    let calls = vec![
        group_call("a", serde_json::json!({ "cancel_run": true })),
        sleeping_call("b", 1),
        sleeping_call("c", 2),
    ];
    let run = run_group_calls(&session, calls, None).await;

    run.result.expect("a cancelled batch is not an error");
    assert_eq!(run.entered, ["a"]);
    for id in ["b", "c"] {
        let answer = session.only_answer(id).await;
        assert!(answer.contains("cancelled"), "{answer}");
    }
    let requested = session
        .log()
        .await
        .into_iter()
        .filter(|event| matches!(event, SessionEvent::ToolCallRequested { .. }))
        .count();
    assert_eq!(requested, 1, "a call that never started was not requested");
}

#[tokio::test(start_paused = true)]
async fn repair_failure_keeps_the_original_error() {
    let session = Arc::new(FaultSession {
        repair_fails: true,
        ..FaultSession::build(result_of_a).await
    });
    let calls = vec![sleeping_call("a", 0), sleeping_call("b", 1)];
    let run = run_group_calls(&session, calls, Some(2)).await;

    assert_original_error(&run.result);
    assert_eq!(
        session.repairs.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "the repair must have been tried"
    );
}

#[tokio::test]
async fn a_service_without_repair_refuses() {
    let session = MockSession::new(vec![turn_started_event()]);
    let refused = session
        .repair_tool_calls(&sample_session_id(), uuid::Uuid::new_v4(), &["a".into()])
        .await;
    assert!(refused.is_err());
}

// =============================================================================
// Stage 2: one commit path for serial and parallel calls
// =============================================================================

/// Large output, safe to run in parallel.
struct ChattyParallelTools;

#[async_trait]
impl ToolService for ChattyParallelTools {
    async fn execute(
        &self,
        _name: &str,
        _input: serde_json::Value,
    ) -> Result<ToolOutput, ToolError> {
        Ok(ok_output(serde_json::Value::String(chatty_text())))
    }

    async fn list(&self) -> Vec<ToolDefinition> {
        Vec::new()
    }

    async fn describe(&self, _name: &str) -> Option<ToolDefinition> {
        None
    }

    fn metadata_schema(&self) -> std::sync::Arc<[crate::tool_metadata::ToolDefinition]> {
        std::sync::Arc::from([])
    }

    async fn call_concurrency_claim(
        &self,
        _name: &str,
        _input: &serde_json::Value,
    ) -> crate::tools::concurrency::ConcurrencyClaim {
        crate::tools::concurrency::ConcurrencyClaim::Shared
    }
}

/// Records the model-facing text of every successful live completion.
#[derive(Default)]
struct DoneTextCallback {
    texts: Vec<(String, String)>,
}

impl crate::harness::HarnessCallback for DoneTextCallback {
    fn on_tool_call_done(
        &mut self,
        id: &str,
        result: Option<&crate::session::events::ToolOutput>,
        _error: Option<&str>,
        _duration_ms: u64,
    ) {
        if let Some(output) = result {
            let text = crate::providers::message::value_as_model_text(&output.value).into_owned();
            self.texts.push((id.to_string(), text));
        }
    }
}

/// Model-facing text of each persisted `ToolResult`, keyed by call id.
fn persisted_result_texts(
    events: &[crate::session::events::SessionEventRecord],
) -> Vec<(String, String)> {
    events
        .iter()
        .filter_map(|record| match &record.event {
            SessionEvent::ToolResult {
                call_id, output, ..
            } => Some((
                call_id.clone(),
                crate::providers::message::value_as_model_text(&output.value).into_owned(),
            )),
            _ => None,
        })
        .collect()
}

/// The live completion shows what the model will read. A parallel result the
/// Layer-3 budget spilled reaches the callback as the same marker the session
/// log stores, exactly as on the serial path.
#[tokio::test]
async fn parallel_done_callback_sees_the_budgeted_output() {
    let (_scratch, store) = scratch_store();
    let calls: Vec<NativeToolCall> = (0..2)
        .map(|index| NativeToolCall {
            thought_signature: None,
            id: format!("chatty-{index}"),
            name: "chatty".into(),
            arguments: serde_json::json!({ "part": index }),
        })
        .collect();
    let session = durable_session().await;
    let mut deps = scoped_deps(session.clone(), Arc::new(ChattyParallelTools));
    deps.llm = CapturingProvider::with_tool_calls("calling…", calls);
    deps.turn_budget = Some(Arc::new(crate::tools::turn_budget::TurnResultBudget::new(
        10,
    )));
    deps.result_store = Some(store);
    deps.parallel_tool_concurrency = Some(4);

    let mut callback = DoneTextCallback::default();
    let state = AgentHarness::new(deps)
        .run_turn(&sample_session_id(), &mut callback)
        .await
        .expect("run_turn should succeed");
    assert_eq!(state, TurnState::Continue);

    let events = session
        .get_events(&sample_session_id(), None, None)
        .await
        .unwrap();
    let mut persisted = persisted_result_texts(&events);
    persisted.sort();
    let mut live = callback.texts;
    live.sort();
    assert_eq!(persisted.len(), 2, "one ToolResult per call");
    assert!(
        persisted
            .iter()
            .any(|(_, text)| text.contains("[Full output persisted: ")),
        "precondition: the budget spilled a result:\n{persisted:?}"
    );
    assert_eq!(
        live, persisted,
        "the live completion must carry the stored text"
    );
}

/// Private JSONL input never reaches the Layer-3 budget: neither the stored
/// result nor the live completion is replaced by a spill marker.
#[tokio::test]
async fn private_input_result_is_never_spilled() {
    let (_scratch, store) = scratch_store();
    let call = NativeToolCall {
        id: "jsonl-0".into(),
        name: "bash".into(),
        arguments: serde_json::json!({
            "process_action": "write_stdin",
            "process_id": 19,
            "record": "RECORD"
        }),
        thought_signature: None,
    };
    let session = MockSession::new(vec![turn_started_event(), user_message_event("write")]);
    let tools = ScriptedTools::new_capturing(vec![Ok(ok_output(serde_json::Value::String(
        chatty_text(),
    )))]);
    let mut deps = capturing_deps(session.clone(), tools, vec![call]);
    deps.turn_budget = Some(Arc::new(crate::tools::turn_budget::TurnResultBudget::new(
        10,
    )));
    deps.result_store = Some(store);

    let mut callback = DoneTextCallback::default();
    let state = AgentHarness::new(deps)
        .run_turn(&sample_session_id(), &mut callback)
        .await
        .expect("run_turn should succeed");
    assert_eq!(state, TurnState::Continue);

    let persisted = persisted_result_texts(&session.snapshot().await);
    assert_eq!(persisted, vec![("jsonl-0".to_string(), chatty_text())]);
    assert_eq!(callback.texts, persisted);
}

// =============================================================================
// Stage 2: one admission path for serial and parallel calls
// =============================================================================

/// Offers one parallel-safe tool, `sleep_tool`. Any other name is unknown and
/// gets the `Global` claim, as in the scoped service.
#[derive(Default)]
struct RepairableSleepTools {
    names: Mutex<Vec<String>>,
    /// The scheduled claim each execution saw.
    scheduled: Mutex<Vec<Option<crate::tools::concurrency::ConcurrencyClaim>>>,
}

#[async_trait]
impl ToolService for RepairableSleepTools {
    async fn execute(&self, name: &str, input: serde_json::Value) -> Result<ToolOutput, ToolError> {
        self.names.lock().await.push(name.to_string());
        self.scheduled
            .lock()
            .await
            .push(crate::tools::concurrency::scheduled_claim());
        if name != "sleep_tool" {
            return Err(ToolError::NotFound { name: name.into() });
        }
        let ms = input
            .get("delay_ms")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
        Ok(ok_output(serde_json::json!({ "slept_ms": ms })))
    }

    async fn list(&self) -> Vec<ToolDefinition> {
        vec![ToolDefinition {
            name: "sleep_tool".into(),
            description: String::new(),
            input_schema: serde_json::json!({}),
            source: crate::tools::service::ToolSource::Builtin,
            metadata: Default::default(),
        }]
    }

    async fn describe(&self, name: &str) -> Option<ToolDefinition> {
        self.list().await.into_iter().find(|def| def.name == name)
    }

    fn metadata_schema(&self) -> std::sync::Arc<[crate::tool_metadata::ToolDefinition]> {
        std::sync::Arc::from([])
    }

    async fn call_concurrency_claim(
        &self,
        name: &str,
        _input: &serde_json::Value,
    ) -> crate::tools::concurrency::ConcurrencyClaim {
        if name == "sleep_tool" {
            crate::tools::concurrency::ConcurrencyClaim::Shared
        } else {
            crate::tools::concurrency::ConcurrencyClaim::global()
        }
    }
}

/// Name repair runs before grouping, so a call whose name only needed
/// repair is scheduled with the claim of the tool it actually reaches.
#[tokio::test]
async fn a_repaired_name_joins_the_parallel_group() {
    let calls = vec![
        NativeToolCall {
            thought_signature: None,
            id: "r-0".into(),
            name: "Sleep_Tool".into(),
            arguments: serde_json::json!({ "delay_ms": 200 }),
        },
        NativeToolCall {
            thought_signature: None,
            id: "r-1".into(),
            name: "sleep_tool".into(),
            arguments: serde_json::json!({ "delay_ms": 200, "part": 1 }),
        },
    ];
    let session = MockSession::new(vec![turn_started_event(), user_message_event("sleep")]);
    let tools = Arc::new(RepairableSleepTools::default());
    let mut deps = scoped_deps(session.clone(), tools.clone());
    deps.llm = CapturingProvider::with_tool_calls("calling…", calls);
    deps.parallel_tool_concurrency = Some(4);

    let started = std::time::Instant::now();
    let state = AgentHarness::new(deps)
        .run_turn(&sample_session_id(), &mut NoopHarnessCallback)
        .await
        .expect("run_turn should succeed");
    assert_eq!(state, TurnState::Continue);
    let elapsed = started.elapsed();

    assert_eq!(
        *tools.names.lock().await,
        vec!["sleep_tool".to_string(), "sleep_tool".to_string()]
    );
    let requested: Vec<String> = session
        .snapshot()
        .await
        .iter()
        .filter_map(|record| match &record.event {
            SessionEvent::ToolCallRequested { name, .. } => Some(name.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(requested, vec!["sleep_tool", "sleep_tool"]);
    assert!(
        elapsed < std::time::Duration::from_millis(350),
        "the repaired call must run beside its sibling, took {elapsed:?}"
    );
}

/// Two identical calls in one batch execute once; the second answer is the
/// first result with zero latency. The tool claims `Shared`, so only the
/// duplicate check keeps the batch off the parallel path.
#[tokio::test]
async fn duplicate_calls_in_one_batch_run_once() {
    let calls: Vec<NativeToolCall> = ["dup-0", "dup-1"]
        .iter()
        .map(|id| NativeToolCall {
            thought_signature: None,
            id: (*id).into(),
            name: "sleep_tool".into(),
            arguments: serde_json::json!({ "delay_ms": 0 }),
        })
        .collect();
    let session = MockSession::new(vec![turn_started_event(), user_message_event("sleep")]);
    let tools = Arc::new(RepairableSleepTools::default());
    let mut deps = scoped_deps(session.clone(), tools.clone());
    deps.llm = CapturingProvider::with_tool_calls("calling…", calls);
    deps.parallel_tool_concurrency = Some(4);

    let state = AgentHarness::new(deps)
        .run_turn(&sample_session_id(), &mut NoopHarnessCallback)
        .await
        .expect("run_turn should succeed");
    assert_eq!(state, TurnState::Continue);

    assert_eq!(
        tools.names.lock().await.len(),
        1,
        "the duplicate must not execute"
    );
    let results: Vec<(String, u64)> = session
        .snapshot()
        .await
        .iter()
        .filter_map(|record| match &record.event {
            SessionEvent::ToolResult {
                call_id, output, ..
            } => Some((call_id.clone(), output.metadata.latency_ms)),
            _ => None,
        })
        .collect();
    assert_eq!(results.len(), 2, "both calls are answered");
    assert_eq!(results[1], ("dup-1".to_string(), 0));
}

// =============================================================================
// Stage 2: one execution future for serial and parallel calls
// =============================================================================

/// Delays every `ToolCallRequested` write by 150 ms.
struct SlowRequestSession {
    inner: Arc<MockSession>,
}

#[async_trait]
impl SessionService for SlowRequestSession {
    async fn attach(&self, id: SessionId) -> Result<SessionHandle, SessionError> {
        self.inner.attach(id).await
    }

    async fn get_events(
        &self,
        id: &SessionId,
        from: Option<EventSeq>,
        to: Option<EventSeq>,
    ) -> Result<Vec<SessionEventRecord>, SessionError> {
        self.inner.get_events(id, from, to).await
    }

    async fn emit_event(
        &self,
        id: &SessionId,
        event: SessionEvent,
    ) -> Result<EventSeq, SessionError> {
        if matches!(event, SessionEvent::ToolCallRequested { .. }) {
            tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        }
        self.inner.emit_event(id, event).await
    }

    async fn subscribe(
        &self,
        id: &SessionId,
    ) -> Result<broadcast::Receiver<SessionEventRecord>, SessionError> {
        self.inner.subscribe(id).await
    }

    async fn wake(&self, id: &SessionId) -> Result<SessionHandle, SessionError> {
        self.inner.wake(id).await
    }

    async fn detach(&self, id: &SessionId) -> Result<(), SessionError> {
        self.inner.detach(id).await
    }
}

/// A serial call's duration is its execution, not the bookkeeping before it,
/// matching the parallel path.
#[tokio::test]
async fn serial_call_is_timed_from_its_own_start() {
    let call = NativeToolCall {
        thought_signature: None,
        id: "s-0".into(),
        name: "sleep_tool".into(),
        arguments: serde_json::json!({ "delay_ms": 10 }),
    };
    let inner = MockSession::new(vec![turn_started_event(), user_message_event("sleep")]);
    let session = Arc::new(SlowRequestSession {
        inner: inner.clone(),
    });
    let mut deps = scoped_deps(session, Arc::new(DelayByArgTools));
    deps.llm = CapturingProvider::with_tool_calls("calling…", vec![call]);

    let state = AgentHarness::new(deps)
        .run_turn(&sample_session_id(), &mut NoopHarnessCallback)
        .await
        .expect("run_turn should succeed");
    assert_eq!(state, TurnState::Continue);

    let latency = inner
        .snapshot()
        .await
        .iter()
        .find_map(|record| match &record.event {
            SessionEvent::ToolResult { output, .. } => Some(output.metadata.latency_ms),
            _ => None,
        })
        .expect("one ToolResult");
    assert!(
        latency < 100,
        "latency {latency} ms includes the request write"
    );
}

// =============================================================================
// Stage 3: a halted or vetoed turn's close-out is one write
// =============================================================================

/// Halts (`"policy stop"`) or vetoes (`"keep going"`) every turn.
struct FixedVerdict {
    halt: bool,
}

#[async_trait]
impl crate::verification::TurnVerifier for FixedVerdict {
    async fn verify(
        &self,
        _ctx: &crate::verification::TurnVerifyContext<'_>,
        _cancel: &tokio_util::sync::CancellationToken,
    ) -> crate::verification::VerifierVerdict {
        if self.halt {
            crate::verification::VerifierVerdict::Halt {
                reason: "policy stop".into(),
            }
        } else {
            crate::verification::VerifierVerdict::Veto {
                reason: "keep going".into(),
            }
        }
    }
}

fn closing_of_c2(event: &SessionEvent) -> bool {
    matches!(event, SessionEvent::ToolError { call_id, .. } if call_id == "c2")
}

/// One turn that asks for `c1` and `c2` and meets a fixed verdict. Returns
/// the turn's result and how many model calls the run made.
async fn verdict_turn(
    session: &Arc<FaultSession>,
    halt: bool,
) -> (Result<TurnState, crate::harness::HarnessError>, usize) {
    let provider =
        CapturingProvider::with_tool_calls("", vec![read_call("c1", "a"), read_call("c2", "b")]);
    let chain = crate::verification::VerifierChain::builder()
        .with(Arc::new(FixedVerdict { halt }))
        .build();
    let harness = AgentHarness::new(HarnessDeps {
        llm: provider.clone(),
        verifier_chain: Some(Arc::new(chain)),
        ..scoped_deps(session.clone(), ScriptedTools::new(vec![]))
    });
    let result = harness
        .run_turn(&sample_session_id(), &mut NoopHarnessCallback)
        .await;
    let calls = provider.captured.lock().await.len();
    (result, calls)
}

/// The verdict message and the closings it wrote, in log order.
async fn close_out(session: &FaultSession) -> Vec<String> {
    session
        .log()
        .await
        .into_iter()
        .filter_map(|event| match event {
            SessionEvent::UserMessage {
                content,
                synthetic: true,
                ..
            } if content.text.starts_with('[') => Some(content.text),
            SessionEvent::ToolError { call_id, error, .. }
                if error.starts_with("call not executed") =>
            {
                Some(call_id)
            }
            _ => None,
        })
        .collect()
}

/// Whether the closings carry the turn of the reply whose calls they close,
/// while the verdict message has a turn of its own.
async fn closings_keep_the_reply_turn(session: &FaultSession) -> bool {
    let log = session.log().await;
    let reply_turn = log.iter().find_map(|event| match event {
        SessionEvent::AssistantMessage { turn_id, .. } => Some(*turn_id),
        _ => None,
    });
    let message_turn = log.iter().find_map(|event| match event {
        SessionEvent::UserMessage {
            turn_id,
            synthetic: true,
            ..
        } => Some(*turn_id),
        _ => None,
    });
    let closing_turns: Vec<_> = log
        .iter()
        .filter_map(|event| match event {
            SessionEvent::ToolError { turn_id, .. } => Some(*turn_id),
            _ => None,
        })
        .collect();
    closing_turns.len() == 2
        && closing_turns.iter().all(|turn| Some(*turn) == reply_turn)
        && message_turn.is_some()
        && message_turn != reply_turn
}

#[tokio::test]
async fn halt_close_out_lands_in_one_batch() {
    let session = FaultSession::new(|_| false).await;
    let (result, _) = verdict_turn(&session, true).await;
    assert_eq!(result.expect("a halted turn ends cleanly"), TurnState::Done);
    assert_eq!(
        close_out(&session).await,
        ["[stop hook halt] policy stop", "c1", "c2"]
    );
    assert!(closings_keep_the_reply_turn(&session).await);

    let session = FaultSession::new(closing_of_c2).await;
    let (result, _) = verdict_turn(&session, true).await;
    assert!(result.is_err(), "a refused close-out is reported");
    assert_eq!(
        close_out(&session).await,
        Vec::<String>::new(),
        "a refused closing takes the halt message and the other closing with it"
    );
}

#[tokio::test]
async fn veto_close_out_lands_in_one_batch() {
    let session = FaultSession::new(|_| false).await;
    let (result, _) = verdict_turn(&session, false).await;
    assert_eq!(
        result.expect("a vetoed turn continues"),
        TurnState::Continue
    );
    assert_eq!(
        close_out(&session).await,
        ["[verifier veto] keep going", "c1", "c2"]
    );
    assert!(closings_keep_the_reply_turn(&session).await);

    let session = FaultSession::new(closing_of_c2).await;
    let (result, _) = verdict_turn(&session, false).await;
    assert!(result.is_err(), "a refused close-out is reported");
    assert_eq!(
        close_out(&session).await,
        Vec::<String>::new(),
        "a refused closing takes the veto message and the other closing with it"
    );
}

#[tokio::test]
async fn a_failed_halt_batch_ends_the_turn_with_the_error() {
    let session = FaultSession::new(closing_of_c2).await;
    let (result, model_calls) = verdict_turn(&session, true).await;

    let error = result.expect_err("a refused close-out ends the turn");
    assert!(
        error.to_string().contains("simulated storage failure"),
        "{error}"
    );
    assert_eq!(
        model_calls, 1,
        "no salvage turn runs after a failed close-out"
    );
}

/// Run two distinct `sleep_tool` calls in one batch and return the scheduled
/// claim each execution saw, in execution order.
async fn scheduled_claims_seen(
    concurrency: Option<usize>,
) -> Vec<Option<crate::tools::concurrency::ConcurrencyClaim>> {
    let calls = (0..2)
        .map(|part| NativeToolCall {
            thought_signature: None,
            id: format!("s-{part}"),
            name: "sleep_tool".into(),
            arguments: serde_json::json!({ "delay_ms": 0, "part": part }),
        })
        .collect();
    let session = MockSession::new(vec![turn_started_event(), user_message_event("sleep")]);
    let tools = Arc::new(RepairableSleepTools::default());
    let mut deps = scoped_deps(session, tools.clone());
    deps.llm = CapturingProvider::with_tool_calls("calling…", calls);
    deps.parallel_tool_concurrency = concurrency;
    let state = AgentHarness::new(deps)
        .run_turn(&sample_session_id(), &mut NoopHarnessCallback)
        .await
        .expect("run_turn should succeed");
    assert_eq!(state, TurnState::Continue);
    let seen = tools.scheduled.lock().await.clone();
    seen
}

/// A parallel group hands dispatch the claim it was grouped by, so dispatch
/// can refuse a call whose claim changed. Serial calls carry none.
#[tokio::test]
async fn parallel_calls_carry_their_scheduled_claim() {
    use crate::tools::concurrency::ConcurrencyClaim;
    assert_eq!(
        scheduled_claims_seen(Some(4)).await,
        vec![
            Some(ConcurrencyClaim::Shared),
            Some(ConcurrencyClaim::Shared)
        ]
    );
    assert_eq!(scheduled_claims_seen(None).await, vec![None, None]);
}

/// A canonical handler that sleeps for its `ms` argument and claims `Shared`.
struct CanonicalSleep;

#[async_trait]
impl crate::tools::handlers::ToolHandler for CanonicalSleep {
    async fn invoke(&self, input: serde_json::Value) -> Result<ToolOutput, ToolError> {
        let ms = input["ms"].as_u64().unwrap_or(0);
        tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
        Ok(ok_output(serde_json::json!("ok")))
    }

    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "canonical_sleep".into(),
            description: "sleeps for the given time".into(),
            input_schema: serde_json::json!({ "type": "object" }),
            source: crate::tools::service::ToolSource::Builtin,
            metadata: crate::tools::service::ToolDefinitionMetadata {
                concurrent_safe: true,
                idempotent: true,
                ..Default::default()
            },
        }
    }

    fn concurrency_claim(
        &self,
        _input: &serde_json::Value,
    ) -> crate::tools::concurrency::ConcurrencyClaim {
        crate::tools::concurrency::ConcurrencyClaim::Shared
    }
}

/// The production shape: a scoped service bound to the canonical registry.
/// Two read calls of one canonical tool overlap instead of running in turn.
#[tokio::test]
async fn canonical_reads_overlap_on_the_scoped_service() {
    let registry = Arc::new(crate::tools::registry::ToolHandlerRegistry::new());
    let definition = crate::tools::handlers::ToolHandler::definition(&CanonicalSleep);
    registry
        .register(
            crate::tools::descriptor::ToolCapabilityDescriptor::from_definition(&definition, 0),
            Arc::new(CanonicalSleep),
        )
        .unwrap();
    let mut inner = crate::tools::runtime::LoopToolRegistry::new();
    inner.bind_canonical_registry(Arc::clone(&registry), Arc::new(|_| true));
    assert!(
        inner.bind_canonical_facade(crate::capability::zahir_facade::ZahirFacade::new(
            registry.as_ref().clone(),
            Arc::new(crate::capability::ownership::OwnershipTree::new()),
        ))
    );
    let entry = registry.resolve_entry("canonical_sleep").unwrap();
    inner.register(Box::new(
        crate::tools::adapters::McpRegistryTool::from_registry_entry(
            Arc::clone(&entry.handler),
            &entry.descriptor,
        ),
    ));
    let tools: Arc<dyn ToolService> = Arc::new(crate::tools::ScopedToolService::new(
        Arc::new(inner),
        std::collections::BTreeSet::new(),
    ));
    let session = FaultSession::new(|_| false).await;
    let harness = AgentHarness::new(HarnessDeps {
        parallel_tool_concurrency: Some(4),
        ..scoped_deps(session.clone(), tools)
    });
    // The prompt covered the two events `durable_session` seeds.
    harness
        .last_prompt_seq
        .store(2, std::sync::atomic::Ordering::Relaxed);
    let calls = ["a", "b"]
        .into_iter()
        .map(|id| NativeToolCall {
            thought_signature: None,
            id: id.into(),
            name: "canonical_sleep".into(),
            arguments: serde_json::json!({ "ms": 300, "id": id }),
        })
        .collect();
    let started = std::time::Instant::now();
    let executed = harness
        .act(
            &sample_session_id(),
            uuid::Uuid::new_v4(),
            calls,
            &mut NoopHarnessCallback,
            0,
            &tokio_util::sync::CancellationToken::new(),
        )
        .await
        .expect("both reads run");
    let elapsed = started.elapsed();
    assert_eq!(executed, 2);
    assert!(
        elapsed < std::time::Duration::from_millis(500),
        "two 300 ms reads must overlap, took {elapsed:?}"
    );
}
