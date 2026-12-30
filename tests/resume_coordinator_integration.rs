//! Integration tests for the mid-run trajectory resume boot scan.
//!
//! Spec: docs/superpowers/specs/2026-05-21-mid-run-trajectory-resume-design.md §7.

// test-only tuple return type reads clearer inline.
#![allow(clippy::type_complexity)]

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use tokio::sync::Mutex;

use alephcore::gateway::agent_instance::AgentInstance;
use alephcore::gateway::agent_instance::AgentRegistry;
use alephcore::gateway::event_emitter::EventEmitter;
use alephcore::gateway::execution_adapter::ExecutionAdapter;
use alephcore::gateway::execution_engine::{ExecutionError, RunRequest, RunStatus};
use alephcore::gateway::session_store::file_backend::{FileSessionStore, FileSessionStoreConfig};
use alephcore::gateway::session_store::SessionStore;
use alephcore::gateway::telecom::persisted_marker::MARKER_VERSION;
use alephcore::gateway::telecom::{PersistedTelecomMarker, TelecomPublicContext};
use alephcore::gateway::ResumeCoordinator;
use alephcore::resilience::{AgentTask, Lane, RiskLevel, StateDatabase, TaskStatus};
use alephcore::routing::session_key::SessionKey;
use alephcore::session::events::{
    now_ms, Durability, EventSeq, Retire, RunOutcome, SessionEvent, TurnId,
};
use alephcore::session::store::{migrate_add_session_events, SessionEventStore, SqliteEventStore};
use alephcore::session::SessionError;
use alephcore::ResumeConfig;

/// Mock `ExecutionAdapter` that records every `execute` call's
/// `(session_key, metadata, model_override)` so the test can assert resume
/// signalling.
///
/// The third element is ④'s carrier: the crashed run's model pin rides on
/// `RunRequest.model_override` and NOT on metadata, precisely because the
/// override governs this run only and never writes back to the session row.
/// Asserting it from the metadata map would therefore pass on a resume that
/// pinned nothing.
struct RecordingAdapter {
    calls: Arc<Mutex<Vec<Call>>>,
    /// The `RunRequest.telecom_public` each `execute` received, in call order
    /// (the resume gate's consumer end: what the engine is actually handed).
    telecom: Arc<Mutex<Vec<Option<TelecomPublicContext>>>>,
}

type Call = (
    String,
    HashMap<String, String>,
    Option<alephcore::gateway::model_override::ModelOverride>,
);

impl RecordingAdapter {
    fn new() -> Self {
        Self {
            calls: Arc::new(Mutex::new(Vec::new())),
            telecom: Arc::new(Mutex::new(Vec::new())),
        }
    }
}

#[async_trait]
impl ExecutionAdapter for RecordingAdapter {
    async fn execute(
        &self,
        request: RunRequest,
        _agent: Arc<AgentInstance>,
        _emitter: Arc<dyn EventEmitter + Send + Sync>,
    ) -> Result<(), ExecutionError> {
        self.telecom
            .lock()
            .await
            .push(request.telecom_public.clone());
        self.calls.lock().await.push((
            request.session_key.to_key_string(),
            request.metadata.clone(),
            request.model_override.clone(),
        ));
        Ok(())
    }

    async fn cancel(&self, run_id: &str) -> Result<(), ExecutionError> {
        Err(ExecutionError::RunNotFound(run_id.to_string()))
    }

    async fn get_status(&self, _run_id: &str) -> Option<RunStatus> {
        None
    }

    async fn active_run_count(&self) -> usize {
        0
    }
}

/// Build an `AgentRegistry` containing one agent whose id matches the
/// `SessionKey` under test, so `retrigger`'s `registry.get(agent_id)`
/// resolves.
async fn registry_with_agent(agent_id: &str) -> Arc<AgentRegistry> {
    registry_with_agents(&[agent_id]).await
}

/// The same registry with one agent per id, all sharing one session manager
/// — for scans that walk several sessions of different agents at once.
async fn registry_with_agents(agent_ids: &[&str]) -> Arc<AgentRegistry> {
    use alephcore::gateway::agent_instance::AgentInstanceConfig;
    use alephcore::gateway::session_manager::{SessionManager, SessionManagerConfig};

    // This test binary only exercises configured deployments. The unpublished
    // catalog case runs in work_continuity, with its own process-wide slot.
    static CATALOG: std::sync::Once = std::sync::Once::new();
    CATALOG.call_once(|| {
        use alephcore::providers::session_model_handle::{
            publish_selectable_models, SelectableModelsSnapshot,
        };
        let mut config = alephcore::Config::default();
        let mut signed = alephcore::ProviderConfig::test_config("signed-model");
        signed.protocol = Some("anthropic".into());
        signed.models.push(cross_model::OPUS.into());
        signed.models.push(cross_model::SONNET.into());
        config.providers = [
            ("signed".into(), signed),
            (
                "openai".into(),
                alephcore::ProviderConfig::test_config("aleph-test-model"),
            ),
            (
                "backup".into(),
                alephcore::ProviderConfig::test_config("active"),
            ),
        ]
        .into();
        let names: std::collections::BTreeSet<_> = config.providers.keys().cloned().collect();
        publish_selectable_models(SelectableModelsSnapshot::from_config(
            &config,
            names.clone(),
            &names,
            |_| true,
        ));
    });

    let temp = tempfile::tempdir().unwrap();
    let sm = Arc::new(
        SessionManager::new(SessionManagerConfig {
            db_path: temp.path().join("sessions.db"),
            ..Default::default()
        })
        .expect("session manager"),
    );
    let registry = Arc::new(AgentRegistry::new());
    for agent_id in agent_ids {
        let cfg = AgentInstanceConfig {
            agent_id: (*agent_id).to_string(),
            workspace: temp.path().join("ws"),
            agent_dir: temp.path().join("agents").join(agent_id),
            ..Default::default()
        };
        // `AgentRegistry::register` takes `AgentInstance` BY VALUE (not `Arc`)
        // and is `async` (verified: agent_instance.rs:551). `get` then returns
        // `Arc<AgentInstance>`.
        let agent = AgentInstance::new(cfg, sm.clone()).unwrap();
        registry.register(agent).await;
    }
    // The dirs must outlive the registry, which outlives this frame. Registered
    // for removal at process exit instead of abandoned: this helper is called
    // once per test, so `mem::forget` here left 14 trees behind every run.
    let _ = alephcore::utils::scratch::keep_until_exit(temp);
    registry
}

fn store() -> Arc<dyn SessionEventStore> {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    migrate_add_session_events(&conn).unwrap();
    Arc::new(SqliteEventStore::new(conn))
}

/// A real `SessionStore` in its own directory, so parallel tests in this
/// binary cannot see each other's session rows.
///
/// The coordinator reads the resumed session's persisted owner/scope from
/// here. A test that seeds no row gets the legacy/pre-P1 shape — no row, no
/// scope stamp, resume behaves exactly as it did before P1.
fn sessions() -> Arc<dyn SessionStore> {
    // A `OnceLock<TempDir>` would never drop — statics don't — so the root is
    // registered for removal at process exit instead.
    static ROOT: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let base = ROOT
        .get_or_init(|| {
            alephcore::utils::scratch::keep_until_exit(tempfile::tempdir().expect("tempdir"))
        })
        .join(format!("sessions-{n}"));
    std::fs::create_dir_all(&base).expect("session dir");
    Arc::new(
        FileSessionStore::new(FileSessionStoreConfig {
            base_dir: base,
            ..Default::default()
        })
        .expect("file session store"),
    )
}

/// Process-global goal store shared by every test in this binary —
/// `goal::init_global` is a first-set-wins `OnceCell`, so tests must share
/// one store and distinguish themselves by unique session keys.
fn shared_goal_store() -> Arc<alephcore::goal::GoalStore> {
    static STORE: std::sync::OnceLock<Arc<alephcore::goal::GoalStore>> = std::sync::OnceLock::new();
    STORE
        .get_or_init(|| {
            let dir = tempfile::tempdir().unwrap();
            let store =
                Arc::new(alephcore::goal::GoalStore::open(&dir.path().join("goals.db")).unwrap());
            // The db file must outlive every test in the binary — but not the
            // binary itself.
            let _ = alephcore::utils::scratch::keep_until_exit(dir);
            alephcore::goal::init_global(store.clone());
            store
        })
        .clone()
}

/// A user turn with a concrete model envelope and an unfinished tool call.
async fn seed_interrupted_run(store: &Arc<dyn SessionEventStore>, sid: &SessionKey) {
    seed_interrupted_run_with_envelope(store, sid, Some(served())).await;
}

/// The same crash, with ④'s knob envelope frozen onto the `RunStarted` marker
/// the way `harness_bridge::runner_impl` writes it for every run since.
async fn seed_interrupted_run_with_envelope(
    store: &Arc<dyn SessionEventStore>,
    sid: &SessionKey,
    envelope: Option<alephcore::session::events::RunEnvelopeSnapshot>,
) {
    seed_interrupted_run_with(store, sid, envelope, PersistedTelecomMarker::Ordinary).await;
}

/// The same crash with the `RunStarted` telecom provenance marker spelled out
/// — the only way a test can reach the Legacy / Unknown / Corrupt / Public
/// arms of the resume provenance gate.
async fn seed_interrupted_run_with(
    store: &Arc<dyn SessionEventStore>,
    sid: &SessionKey,
    envelope: Option<alephcore::session::events::RunEnvelopeSnapshot>,
    marker: PersistedTelecomMarker,
) {
    let tid = TurnId::new_v4();
    let at = now_ms();
    let events: Vec<SessionEvent> = vec![
        SessionEvent::TurnStarted {
            turn_id: tid,
            trigger: alephcore::session::events::TurnTrigger::UserMessage,
            at,
        },
        SessionEvent::UserMessage {
            turn_id: tid,
            content: alephcore::session::events::MessageContent {
                text: "do a long task".into(),
                blocks: vec![],
                thinking: None,
                thinking_signature: None,
            },
            at: at + 1,
            synthetic: false,
            author_user_id: None,
        },
        SessionEvent::RunStarted {
            workspace_evidence: None,
            run_id: "run-1".into(),
            at: at + 2,
            project_root: None,
            envelope,
            telecom_provenance: marker,
        },
        SessionEvent::ToolCallRequested {
            identity: None,
            turn_id: tid,
            call_id: "dangling-1".into(),
            name: "bash_exec".into(),
            input: serde_json::json!({"cmd": "sleep 999"}),
            at: at + 3,
        },
        // A crash before admission is safe to repair. Legacy requests are tested separately.
        SessionEvent::ToolExecutionTracked {
            key: alephcore::session::ToolExecutionKey {
                turn_id: tid,
                call_id: "dangling-1".into(),
            },
            parent: None,
            operation_owner_user_id: None,
            at: at + 3,
        },
    ];
    let batch: Vec<_> = events.into_iter().map(|event| (event, at)).collect();
    store
        .append_batch(sid, 1, &batch, None, Durability::Barrier)
        .await
        .unwrap();
}

/// I2: a resumed run in a project room must reach the engine carrying the
/// ROOM's scope, not just its folder.
///
/// Driven through the whole production path — a real session row stamped by
/// `get_or_create` under the room's ambient scope, the real boot scan, and the
/// metadata the `ExecutionAdapter` actually receives — because the defect was
/// precisely that `retrigger` built its metadata without ever consulting the
/// row. `run_loop::with_request_scope` reads this map and nothing else, and
/// `scope_from_metadata` is fail-closed: an unstamped resume runs unscoped and
/// writes the room's memory to the base partition, which is org-tier and shared
/// with every user.
#[tokio::test]
async fn a_resumed_room_run_reaches_the_engine_with_the_rooms_scope() {
    let store = store();
    let sid = SessionKey::main("resume-scope");
    seed_interrupted_run(&store, &sid).await;

    // The durable row the coordinator has to rehydrate from, written the way
    // production writes it: `get_or_create` stamps whatever scope is ambient.
    let sessions = sessions();
    alephcore::scope::with_scope(
        Some(alephcore::scope::ScopeAttribution {
            owner_user_id: "u-alice".to_string(),
            scope: alephcore::scope::ScopeId::Project("p-standup".to_string()),
        }),
        sessions.get_or_create(&sid),
    )
    .await
    .expect("session row");

    let adapter = Arc::new(RecordingAdapter::new());
    let calls = adapter.calls.clone();
    let registry = registry_with_agent(sid.agent_id()).await;

    let coordinator = Arc::new(ResumeCoordinator::new(
        store.clone(),
        ResumeConfig::default(),
        adapter as Arc<dyn ExecutionAdapter>,
        registry,
        sessions,
        test_bus(),
    ));
    assert_eq!(coordinator.resume_interrupted_runs().await.resumed, 1);

    let calls = calls.lock().await;
    let (_key, metadata, _model) = calls.first().expect("the resumed run reached the adapter");
    // Assert through the consumer, not the raw keys: this is the exact call
    // `with_request_scope` makes on the way into the run.
    let scope = alephcore::scope::scope_from_metadata(metadata)
        .expect("a resumed room run must carry a scope");
    assert_eq!(
        scope.scope,
        alephcore::scope::ScopeId::Project("p-standup".to_string()),
        "the resumed run must stay in the room, not fall back to the org partition"
    );
    assert_eq!(scope.owner_user_id, "u-alice");
}

#[tokio::test]
async fn interrupted_run_is_repaired_and_retriggered() {
    let store = store();
    let sid = SessionKey::main("main");
    seed_interrupted_run(&store, &sid).await;

    let adapter = Arc::new(RecordingAdapter::new());
    let calls = adapter.calls.clone();
    let registry = registry_with_agent(sid.agent_id()).await;

    let coordinator = Arc::new(ResumeCoordinator::new(
        store.clone(),
        ResumeConfig::default(),
        adapter as Arc<dyn ExecutionAdapter>,
        registry,
        sessions(),
        test_bus(),
    ));
    let report = coordinator.resume_interrupted_runs().await;

    assert_eq!(report.scanned, 1);
    assert_eq!(report.resumed, 1);
    assert_eq!(report.abandoned, 0);
    assert_eq!(report.skipped, 0);

    // The crash boundary was repaired: a synthetic ToolError for the
    // dangling call was appended to the log.
    let all = store.load_all_events(&sid).await.unwrap();
    let synthetic_errors: Vec<_> = all
        .iter()
        .filter_map(|r| match &r.event {
            SessionEvent::ToolError { call_id, error, .. } => {
                Some((call_id.clone(), error.clone()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(synthetic_errors.len(), 1);
    assert_eq!(synthetic_errors[0].0, "dangling-1");
    // The tracking pair proves the process stopped before handler admission.
    let repair = &synthetic_errors[0].1;
    assert!(
        repair.contains("NOT EXECUTED"),
        "expected a pre-admission repair, got: {repair}"
    );
    assert!(
        repair.contains("bash_exec"),
        "repair must name the dispatched tool, got: {repair}"
    );

    // `execute` was called exactly once, carrying the resume signal.
    let calls = calls.lock().await;
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, sid.to_key_string());
    assert_eq!(calls[0].1.get("resume").map(String::as_str), Some("true"));
}

/// ④ end to end: the knobs frozen on the crashed run's `RunStarted` reach the
/// dispatched request, and each one reaches it on the carrier that cannot make
/// the resume louder than the run it is replaying.
///
/// Every unit test underneath this builds `RunStartFacts` by hand, so all of
/// them stay green if `retrigger` drops the plan on the floor. This asserts at
/// the consumer end — the `RunRequest` an `ExecutionAdapter` actually receives.
///
/// Two carriers, deliberately different:
/// * the model pin rides `RunRequest.model_override`, which governs this run
///   only. On metadata it would be a session-level fact and the crashed run's
///   model would outlive the resume.
/// * the exec tier rides `RESUME_TIER_CEILING_KEY`, NOT the request-rung
///   `exec_tier` key. The request rung outranks session and global, so a `full`
///   snapshot arriving there would RAISE a conversation the operator had since
///   tightened. The ceiling is composed through `most_restrictive` after all
///   three rungs resolve, so it can only tighten — and this test pins the
///   negative half by name.
#[tokio::test]
async fn a_resume_replays_the_crashed_runs_envelope_on_carriers_that_cannot_raise_it() {
    use alephcore::agents::thinking::{ThinkLevel, THINK_LEVEL_SESSION_KEY};
    use alephcore::gateway::execution_engine::RESUME_TIER_CEILING_KEY;
    use alephcore::memory::session_memory_mode::{MemoryMode, MEMORY_MODE_SESSION_KEY};
    use alephcore::orchestrator::{ExecTier, SessionMode, EXEC_TIER_SESSION_KEY, MODE_SESSION_KEY};

    let store = store();
    let sid = SessionKey::main("envelope-replay");
    seed_interrupted_run_with_envelope(
        &store,
        &sid,
        Some(alephcore::session::events::RunEnvelopeSnapshot {
            local_only: false,
            exec_tier: Some(ExecTier::Ask.id().to_string()),
            session_mode: Some(SessionMode::Code.id().to_string()),
            mode_route_reason: Some("model".into()),
            handoff: None,
            human_turn_id: None,
            memory_partition: None,
            think_level: Some(ThinkLevel::High.id().to_string()),
            memory_mode: Some(MemoryMode::Off.id().to_string()),
            model: Some("aleph-test-model".to_string()),
            model_provider: Some("openai".to_string()),
            allowed_tools: None,
            btw: None,
        }),
    )
    .await;

    let adapter = Arc::new(RecordingAdapter::new());
    let calls = adapter.calls.clone();
    let registry = registry_with_agent(sid.agent_id()).await;

    let coordinator = Arc::new(ResumeCoordinator::new(
        store.clone(),
        ResumeConfig::default(),
        adapter as Arc<dyn ExecutionAdapter>,
        registry,
        sessions(),
        test_bus(),
    ));
    let report = coordinator.resume_interrupted_runs().await;
    assert_eq!(report.resumed, 1);
    assert_eq!(
        report.unsnapshotted, 0,
        "this marker carries an envelope; `unsnapshotted` counts the ones that do not"
    );

    let calls = calls.lock().await;
    let (_key, metadata, model_override) =
        calls.first().expect("the resumed run reached the adapter");

    assert_eq!(
        metadata.get(MODE_SESSION_KEY).map(String::as_str),
        Some(SessionMode::Code.id())
    );
    assert_eq!(
        metadata.get(THINK_LEVEL_SESSION_KEY).map(String::as_str),
        Some(ThinkLevel::High.id())
    );
    assert_eq!(
        metadata.get(MEMORY_MODE_SESSION_KEY).map(String::as_str),
        Some(MemoryMode::Off.id())
    );
    assert_eq!(
        metadata.get(RESUME_TIER_CEILING_KEY).map(String::as_str),
        Some(ExecTier::Ask.id()),
        "the snapshot tier must arrive as a ceiling"
    );
    assert_eq!(
        metadata.get(EXEC_TIER_SESSION_KEY),
        None,
        "and never on the request rung, which outranks session and global"
    );

    match model_override {
        Some(alephcore::gateway::model_override::ModelOverride::Qualified { provider, model }) => {
            assert_eq!(provider, "openai");
            assert_eq!(model, "aleph-test-model");
        }
        other => panic!("expected the snapshot's qualified pin, got {other:?}"),
    }
}

/// The on-demand face does the same work as the boot scan, on one session.
#[tokio::test]
async fn on_demand_resume_repairs_and_retriggers_the_named_session() {
    let store = store();
    let target = SessionKey::main("main");
    let bystander = SessionKey::main("other");
    seed_interrupted_run(&store, &target).await;
    seed_interrupted_run(&store, &bystander).await;

    let adapter = Arc::new(RecordingAdapter::new());
    let calls = adapter.calls.clone();
    let registry = registry_with_agent(target.agent_id()).await;

    let coordinator = ResumeCoordinator::new(
        store.clone(),
        ResumeConfig::default(),
        adapter as Arc<dyn ExecutionAdapter>,
        registry,
        sessions(),
        test_bus(),
    );
    let report = coordinator
        .resume_session(&target)
        .await
        .expect("resume ok");

    assert_eq!(report.scanned, 1, "only the named session is scanned");
    assert_eq!(report.resumed, 1);

    // Named-session scope: the equally-interrupted bystander is untouched. A
    // per-session verb that quietly resumed the whole database would be a very
    // expensive surprise on a machine with hundreds of sessions.
    let calls = calls.lock().await;
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, target.to_key_string());
    assert_eq!(calls[0].1.get("resume").map(String::as_str), Some("true"));

    // Same derivation as boot: the boundary repair ran here too.
    let all = store.load_all_events(&target).await.unwrap();
    assert!(
        all.iter().any(|r| matches!(
            &r.event,
            SessionEvent::ToolError { error, .. } if error.contains("NOT EXECUTED")
        )),
        "on-demand resume must repair the crash boundary, not just re-trigger"
    );
    let bystander_events = store.load_all_events(&bystander).await.unwrap();
    assert!(
        !bystander_events
            .iter()
            .any(|r| matches!(&r.event, SessionEvent::ToolError { .. })),
        "the bystander session must not be repaired by a resume aimed elsewhere"
    );
}

/// Two resumes of one session must never both repair its crash boundary.
///
/// `repair_boundary` is a read-then-append, so two winners append the same
/// synthetic `ToolError` twice and the session ends up with one `call_id`
/// answered by two `tool_result`s — which the provider rejects on every
/// subsequent turn. The boot scan claims one slot per session, so its own
/// candidates never collide; the on-demand face does, including against the
/// boot scan itself.
///
/// The assertion is the invariant, not the lock: **exactly one** repair event,
/// whichever way the two futures interleave. If they serialize instead of
/// racing, the second one's `repairs_for(&reduce_run(..))` sees the first
/// repair and produces nothing — so this holds either way, with no sleep and
/// no ordering assumption.
#[tokio::test]
async fn concurrent_resumes_of_one_session_repair_the_boundary_once() {
    let store = store();
    let sid = SessionKey::main("main");
    seed_interrupted_run(&store, &sid).await;

    let adapter = Arc::new(RecordingAdapter::new());
    let registry = registry_with_agent(sid.agent_id()).await;
    let coordinator = Arc::new(ResumeCoordinator::new(
        store.clone(),
        ResumeConfig::default(),
        adapter as Arc<dyn ExecutionAdapter>,
        registry,
        sessions(),
        test_bus(),
    ));

    let (a, b) = tokio::join!(
        {
            let c = coordinator.clone();
            let sid = sid.clone();
            async move { c.resume_session(&sid).await.expect("resume ok") }
        },
        {
            let c = coordinator.clone();
            let sid = sid.clone();
            async move { c.resume_session(&sid).await.expect("resume ok") }
        }
    );

    let repairs = store
        .load_all_events(&sid)
        .await
        .unwrap()
        .iter()
        .filter(|r| matches!(&r.event, SessionEvent::ToolError { .. }))
        .count();
    assert_eq!(
        repairs, 1,
        "the crash boundary must be repaired exactly once, got {repairs} \
         (reports: {a:?} / {b:?})"
    );
}

/// A clean session answers "nothing to resume" rather than erroring or
/// re-running its last completed turn.
#[tokio::test]
async fn on_demand_resume_of_a_finished_session_is_a_no_op() {
    let store = store();
    let sid = SessionKey::main("main");
    let at = now_ms();
    for (i, ev) in [
        SessionEvent::RunStarted {
            workspace_evidence: None,
            run_id: "run-1".into(),
            at,
            project_root: None,
            envelope: None,
            telecom_provenance: PersistedTelecomMarker::Ordinary,
        },
        SessionEvent::RunFinished {
            run_id: "run-1".into(),
            outcome: RunOutcome::Completed,
            at: at + 1,
        },
    ]
    .into_iter()
    .enumerate()
    {
        store
            .append(&sid, (i as u64) + 1, &ev, now_ms())
            .await
            .unwrap();
    }

    let adapter = Arc::new(RecordingAdapter::new());
    let calls = adapter.calls.clone();
    let registry = registry_with_agent(sid.agent_id()).await;
    let coordinator = ResumeCoordinator::new(
        store.clone(),
        ResumeConfig::default(),
        adapter as Arc<dyn ExecutionAdapter>,
        registry,
        sessions(),
        test_bus(),
    );

    let report = coordinator.resume_session(&sid).await.expect("resume ok");
    assert_eq!(report.scanned, 1);
    assert_eq!(report.effects_confirmed, 0);
    assert_eq!(report.skipped, 1);
    assert_eq!(report.resumed, 0);
    assert!(
        calls.lock().await.is_empty(),
        "must not re-run a finished run"
    );
}

/// A session with no run markers at all is an answer, not an error — and it is
/// distinguishable from "already finished" by `scanned == 0`.
#[tokio::test]
async fn on_demand_resume_of_an_unknown_session_reports_no_runs() {
    let store = store();
    let adapter = Arc::new(RecordingAdapter::new());
    let calls = adapter.calls.clone();
    let sid = SessionKey::main("never-ran");
    let registry = registry_with_agent(sid.agent_id()).await;
    let coordinator = ResumeCoordinator::new(
        store.clone(),
        ResumeConfig::default(),
        adapter as Arc<dyn ExecutionAdapter>,
        registry,
        sessions(),
        test_bus(),
    );

    let report = coordinator.resume_session(&sid).await.expect("resume ok");
    assert_eq!(report, Default::default(), "zero report, not an error");
    assert!(calls.lock().await.is_empty());
}

/// `[resume] enabled = false` switches off the *automatic* scan. An explicit
/// request is a decision the operator has already made, and silently ignoring
/// it is the kind of no-op that reads as a broken feature.
#[tokio::test]
async fn on_demand_resume_works_when_the_boot_scan_is_disabled() {
    let store = store();
    let sid = SessionKey::main("main");
    seed_interrupted_run(&store, &sid).await;

    let adapter = Arc::new(RecordingAdapter::new());
    let calls = adapter.calls.clone();
    let registry = registry_with_agent(sid.agent_id()).await;
    let coordinator = Arc::new(ResumeCoordinator::new(
        store.clone(),
        ResumeConfig {
            enabled: false,
            ..ResumeConfig::default()
        },
        adapter as Arc<dyn ExecutionAdapter>,
        registry,
        sessions(),
        test_bus(),
    ));

    // The scan stays off...
    assert_eq!(
        coordinator.resume_interrupted_runs().await,
        Default::default()
    );
    assert!(calls.lock().await.is_empty());

    // ...and the explicit verb still works.
    let report = coordinator.resume_session(&sid).await.expect("resume ok");
    assert_eq!(report.resumed, 1);
    assert_eq!(calls.lock().await.len(), 1);
}

#[tokio::test]
async fn disabled_config_never_triggers_execute() {
    let store = store();
    let sid = SessionKey::main("main");
    seed_interrupted_run(&store, &sid).await;

    let adapter = Arc::new(RecordingAdapter::new());
    let calls = adapter.calls.clone();
    let registry = registry_with_agent(sid.agent_id()).await;

    // `resume_interrupted_runs` self-guards on `config.enabled`: even
    // when called directly it must scan nothing and trigger nothing.
    let cfg = ResumeConfig {
        enabled: false,
        ..ResumeConfig::default()
    };
    let coordinator = Arc::new(ResumeCoordinator::new(
        store.clone(),
        cfg,
        adapter as Arc<dyn ExecutionAdapter>,
        registry,
        sessions(),
        test_bus(),
    ));
    let report = coordinator.resume_interrupted_runs().await;

    assert_eq!(report, alephcore::gateway::ResumeReport::default());
    assert!(
        calls.lock().await.is_empty(),
        "disabled coordinator must never call execute"
    );
}

/// Seed the state the coordinator itself produces after `n` resumes that each
/// crashed before the resumed run's `RunStarted`: one open run, then `n`
/// `ResumeAttempted` stamps naming it. This is the shape production writes;
/// three bare `RunStarted` (the old fixture) is one it never does, and under
/// the intent-side ratchet that shape reads `attempts: 0` and would retrigger.
async fn seed_crash_looped_run(store: &Arc<dyn SessionEventStore>, sid: &SessionKey, n: u32) {
    let at = now_ms();
    store
        .append(
            sid,
            1,
            &SessionEvent::RunStarted {
                workspace_evidence: None,
                run_id: "r1".into(),
                at,
                project_root: None,
                envelope: Some(served()),
                telecom_provenance: PersistedTelecomMarker::Ordinary,
            },
            at,
        )
        .await
        .unwrap();
    for attempt in 1..=n {
        store
            .append(
                sid,
                1 + u64::from(attempt),
                &SessionEvent::ResumeAttempted { target: 1, attempt },
                at + i64::from(attempt),
            )
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn crash_loop_cap_preserves_the_run_for_a_linked_manual_attempt() {
    let store = store();
    // Unique agent/session key: the goal store is process-global in this
    // test binary, so each abandon-path test owns its own session.
    let sid = SessionKey::main("cap-agent");
    // One RunStarted + 3 intent stamps == default max_attempts.
    seed_crash_looped_run(&store, &sid, 3).await;

    // Automatic limits leave the native goal owner and interrupted run intact.
    let goals = shared_goal_store();
    goals
        .put_with_origin(
            &alephcore::goal::Goal::new(&sid.to_key_string(), "keep shipping", 0, now_ms() as u64)
                .with_pursuit(alephcore::goal::PursuitMode::Active { max_iterations: 5 }),
            None,
        )
        .unwrap();

    let adapter = Arc::new(RecordingAdapter::new());
    let calls = adapter.calls.clone();
    let registry = registry_with_agent(sid.agent_id()).await;

    let coordinator = Arc::new(ResumeCoordinator::new(
        store.clone(),
        ResumeConfig::default(),
        adapter as Arc<dyn ExecutionAdapter>,
        registry,
        sessions(),
        test_bus(),
    ));
    let report = coordinator.resume_interrupted_runs().await;

    assert_eq!(report.scanned, 1);
    assert_eq!(report.resumed, 0);
    assert_eq!(report.abandoned, 0);
    assert_eq!(report.refused[0].1.reason(), "attempt_limit");
    assert!(
        calls.lock().await.is_empty(),
        "capped run must not re-trigger"
    );

    let all = store.load_all_events(&sid).await.unwrap();
    assert_eq!(all.len(), 4);
    let manual = coordinator.resume_session(&sid).await.unwrap();
    assert_eq!(manual.resumed, 1, "{manual:?}");
    assert!(store
        .load_all_events(&sid)
        .await
        .unwrap()
        .iter()
        .any(|row| matches!(
            row.event,
            SessionEvent::ResumeAttempted {
                target: 1,
                attempt: 4
            }
        )));
    let goal = goals
        .get(&sid.to_key_string())
        .unwrap()
        .expect("goal row survives");
    assert_eq!(goal.status, alephcore::goal::GoalStatus::Active);

    // Passive goals also retain their original disposition.
    let passive_sid = SessionKey::main("cap-passive");
    goals
        .put_with_origin(
            &alephcore::goal::Goal::new(
                &passive_sid.to_key_string(),
                "interactive only",
                0,
                now_ms() as u64,
            ),
            None,
        )
        .unwrap();
    let passive_store: Arc<dyn SessionEventStore> = {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        migrate_add_session_events(&conn).unwrap();
        Arc::new(SqliteEventStore::new(conn))
    };
    seed_crash_looped_run(&passive_store, &passive_sid, 3).await;
    let coordinator2 = Arc::new(ResumeCoordinator::new(
        passive_store.clone(),
        ResumeConfig::default(),
        Arc::new(RecordingAdapter::new()) as Arc<dyn ExecutionAdapter>,
        registry_with_agent(passive_sid.agent_id()).await,
        sessions(),
        test_bus(),
    ));
    coordinator2.resume_interrupted_runs().await;
    assert_eq!(
        goals
            .get(&passive_sid.to_key_string())
            .unwrap()
            .unwrap()
            .status,
        alephcore::goal::GoalStatus::Active,
        "a passive goal must survive an automatic hold untouched"
    );
}

#[tokio::test]
async fn a_legacy_abandoned_run_stays_closed_on_scan_and_explicit_continue() {
    let store = store();
    let sid = SessionKey::main("abandon-id-agent");
    seed_crash_looped_run(&store, &sid, 3).await;
    store
        .append(
            &sid,
            5,
            &SessionEvent::RunFinished {
                run_id: "r1".into(),
                outcome: RunOutcome::Abandoned,
                at: now_ms(),
            },
            now_ms(),
        )
        .await
        .unwrap();

    let adapter = Arc::new(RecordingAdapter::new());
    let registry = registry_with_agent(sid.agent_id()).await;
    let coordinator = Arc::new(ResumeCoordinator::new(
        store.clone(),
        ResumeConfig::default(),
        adapter as Arc<dyn ExecutionAdapter>,
        registry,
        sessions(),
        test_bus(),
    ));
    let report = coordinator.resume_interrupted_runs().await;
    assert_eq!((report.resumed, report.abandoned), (0, 0));
    let manual = coordinator.resume_session(&sid).await.unwrap();
    assert_eq!((manual.resumed, manual.abandoned), (0, 0));
    assert_eq!(store.load_all_events(&sid).await.unwrap().len(), 5);
}

/// §5.1 / §5.6: three boots whose retrigger never reaches `RunStarted` — the
/// adapter records the call and writes nothing, i.e. a crash in admit / hook /
/// seed. Under the old counter `trailing_starts` never moved and this looped
/// forever; the intent stamp counts the ATTEMPT, not the run's own marker.
#[tokio::test]
async fn a_retrigger_that_never_starts_is_capped_by_the_intent_stamp() {
    let store = store();
    let sid = SessionKey::main("ratchet-agent");
    seed_interrupted_run(&store, &sid).await;
    let cfg = ResumeConfig {
        max_attempts: 2,
        ..ResumeConfig::default()
    };
    let adapter = Arc::new(RecordingAdapter::new());
    let calls = adapter.calls.clone();
    let registry = registry_with_agent(sid.agent_id()).await;
    // Each boot is a fresh coordinator over the SAME log. The coordinator is
    // built outside the future so the future owns it outright.
    let boot = || {
        let c = Arc::new(ResumeCoordinator::new(
            store.clone(),
            cfg.clone(),
            adapter.clone() as Arc<dyn ExecutionAdapter>,
            registry.clone(),
            sessions(),
            test_bus(),
        ));
        async move { c.resume_interrupted_runs().await }
    };
    let r1 = boot().await;
    assert_eq!((r1.resumed, r1.abandoned), (1, 0));
    let r2 = boot().await;
    assert_eq!((r2.resumed, r2.abandoned), (1, 0));
    let r3 = boot().await;
    assert_eq!((r3.resumed, r3.abandoned), (0, 0));
    assert_eq!(r3.refused[0].1.reason(), "attempt_limit");
    let r4 = boot().await;
    assert_eq!((r4.resumed, r4.abandoned), (0, 0));
    assert_eq!(r4.refused[0].1.reason(), "attempt_limit");
    assert_eq!(
        calls.lock().await.len(),
        2,
        "exactly two retriggers were ever dispatched"
    );
    let stamps: Vec<(u64, u32)> = store
        .load_all_events(&sid)
        .await
        .unwrap()
        .iter()
        .filter_map(|r| match &r.event {
            SessionEvent::ResumeAttempted { target, attempt } => Some((*target, *attempt)),
            _ => None,
        })
        .collect();
    assert_eq!(
        stamps,
        vec![(3, 1), (3, 2)],
        "each stamp names the RunStarted (seq 3) and its ordinal"
    );
}

/// An adapter that, at the moment `execute` is invoked, reads the session's
/// log and records how many `ResumeAttempted` stamps are ALREADY durable.
///
/// The ratchet test above counts boots and stamps after the fact, which a
/// stamp written AFTER the retrigger passes just as well (the mock adapter
/// returns at once, so the stamp lands either way — measured: moving the stamp
/// below `retrigger` left that test green). Only an observer inside `execute`
/// can tell "written before" from "written after".
struct StampWitnessAdapter {
    store: Arc<dyn SessionEventStore>,
    /// Stamp count visible in the log at each `execute` call, in call order.
    seen: Arc<Mutex<Vec<usize>>>,
}

#[async_trait]
impl ExecutionAdapter for StampWitnessAdapter {
    async fn execute(
        &self,
        request: RunRequest,
        _agent: Arc<AgentInstance>,
        _emitter: Arc<dyn EventEmitter + Send + Sync>,
    ) -> Result<(), ExecutionError> {
        let stamps = self
            .store
            .load_all_events(&request.session_key)
            .await
            .map_err(|e| ExecutionError::Failed(e.to_string()))?
            .iter()
            .filter(|r| matches!(r.event, SessionEvent::ResumeAttempted { .. }))
            .count();
        self.seen.lock().await.push(stamps);
        Ok(())
    }

    async fn cancel(&self, run_id: &str) -> Result<(), ExecutionError> {
        Err(ExecutionError::RunNotFound(run_id.to_string()))
    }

    async fn get_status(&self, _run_id: &str) -> Option<RunStatus> {
        None
    }

    async fn active_run_count(&self) -> usize {
        0
    }
}

/// §5.1's ORDER, asserted where it is observable: when the engine is handed
/// the resumed run, this boot's stamp is already in the log. A crash inside
/// `execute` (admit / hook / seed — before the run's own `RunStarted`) then
/// still counts on the next boot.
#[tokio::test]
async fn the_intent_stamp_is_durable_before_the_engine_is_handed_the_run() {
    let store = store();
    let sid = SessionKey::main("stamp-order-agent");
    seed_interrupted_run(&store, &sid).await;
    let seen = Arc::new(Mutex::new(Vec::new()));
    let adapter = Arc::new(StampWitnessAdapter {
        store: store.clone(),
        seen: seen.clone(),
    });
    let registry = registry_with_agent(sid.agent_id()).await;
    for _ in 0..2 {
        let c = Arc::new(ResumeCoordinator::new(
            store.clone(),
            ResumeConfig::default(),
            adapter.clone() as Arc<dyn ExecutionAdapter>,
            registry.clone(),
            sessions(),
            test_bus(),
        ));
        let r = c.resume_interrupted_runs().await;
        assert_eq!(r.resumed, 1);
    }
    assert_eq!(
        *seen.lock().await,
        vec![1, 2],
        "at each execute, this boot's own stamp was already durable"
    );
}

#[tokio::test]
async fn too_old_candidate_preserves_interruption_and_goal() {
    let store = store();
    let sid = SessionKey::main("old-agent");
    let old_at = now_ms() - 2 * 86_400 * 1000; // 2 days > default max_age 1 day
    store
        .append(
            &sid,
            1,
            &SessionEvent::RunStarted {
                workspace_evidence: None,
                run_id: "r-old".into(),
                at: old_at,
                project_root: None,
                envelope: Some(served()),
                telecom_provenance: PersistedTelecomMarker::Ordinary,
            },
            old_at,
        )
        .await
        .unwrap();

    let goals = shared_goal_store();
    goals
        .put_with_origin(
            &alephcore::goal::Goal::new(&sid.to_key_string(), "stale pursuit", 0, now_ms() as u64)
                .with_pursuit(alephcore::goal::PursuitMode::Active { max_iterations: 5 }),
            None,
        )
        .unwrap();

    let adapter = Arc::new(RecordingAdapter::new());
    let calls = adapter.calls.clone();
    let registry = registry_with_agent(sid.agent_id()).await;
    let coordinator = Arc::new(ResumeCoordinator::new(
        store.clone(),
        ResumeConfig::default(),
        adapter as Arc<dyn ExecutionAdapter>,
        registry,
        sessions(),
        test_bus(),
    ));
    let report = coordinator.resume_interrupted_runs().await;

    assert_eq!(report.abandoned, 0);
    assert_eq!(report.refused[0].1.reason(), "too_old");
    assert_eq!(report.resumed, 0);
    assert!(calls.lock().await.is_empty(), "too-old must not re-trigger");

    let goal = goals
        .get(&sid.to_key_string())
        .unwrap()
        .expect("goal row survives");
    assert_eq!(goal.status, alephcore::goal::GoalStatus::Active);
    assert_eq!(store.load_all_events(&sid).await.unwrap().len(), 1);
}

/// `max_age_secs` is measured from the interruption, not from the last
/// ATTEMPT to resume it. Since §5.1 every boot writes a `ResumeAttempted`
/// stamp — the newest marker AND the newest in-scope event — and a stamp that
/// counted as "alive" would let each boot's own attempt resurrect a run the
/// operator's window had already ruled out. Here the run is two days old and
/// the stamp is a moment old: still too old.
#[tokio::test]
async fn a_fresh_stamp_does_not_resurrect_a_run_interrupted_too_long_ago() {
    let store = store();
    let sid = SessionKey::main("stale-stamped-agent");
    let old_at = now_ms() - 2 * 86_400 * 1000; // 2 days > default max_age 1 day
    store
        .append(
            &sid,
            1,
            &SessionEvent::RunStarted {
                workspace_evidence: None,
                run_id: "r-old".into(),
                at: old_at,
                project_root: None,
                envelope: Some(served()),
                telecom_provenance: PersistedTelecomMarker::Ordinary,
            },
            old_at,
        )
        .await
        .unwrap();
    store
        .append(
            &sid,
            2,
            &SessionEvent::ResumeAttempted {
                target: 1,
                attempt: 1,
            },
            now_ms(),
        )
        .await
        .unwrap();

    let adapter = Arc::new(RecordingAdapter::new());
    let calls = adapter.calls.clone();
    let registry = registry_with_agent(sid.agent_id()).await;
    let coordinator = Arc::new(ResumeCoordinator::new(
        store.clone(),
        ResumeConfig::default(),
        adapter as Arc<dyn ExecutionAdapter>,
        registry,
        sessions(),
        test_bus(),
    ));
    let report = coordinator.resume_interrupted_runs().await;

    assert_eq!((report.abandoned, report.resumed), (0, 0));
    assert_eq!(report.refused[0].1.reason(), "too_old");
    assert!(
        calls.lock().await.is_empty(),
        "a fresh stamp must not make a two-day-old run resumable"
    );
}

/// The one thing a [`FaultingStore`] refuses.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Fault {
    /// Any batch carrying a `ResumeAttempted` — the intent stamp (§5.1).
    StampAppend,
    /// Every `load_events_range` — the unanswered tail read (§5.2).
    TailRead,
}

/// A store that refuses exactly one thing and nothing else: every other call
/// reaches the real `SqliteEventStore` underneath, so the rest of the log
/// stays readable and writable and the refusal is the only fault in play.
struct FaultingStore {
    inner: Arc<dyn SessionEventStore>,
    fault: Fault,
}

#[async_trait]
impl SessionEventStore for FaultingStore {
    async fn load_recovery_events(
        &self,
        session_id: &SessionKey,
    ) -> Result<alephcore::session::store::RecoveryEvents, SessionError> {
        self.inner.load_recovery_events(session_id).await
    }

    async fn append_tool_execution_repair(
        &self,
        sid: &SessionKey,
        request: EventSeq,
        generation: Option<u64>,
        expected: alephcore::session::ToolExecutionState,
        event: &SessionEvent,
        at: i64,
    ) -> Result<alephcore::session::store::RepairWrite, SessionError> {
        self.inner
            .append_tool_execution_repair(sid, request, generation, expected, event, at)
            .await
    }

    async fn append_batch(
        &self,
        session_id: &SessionKey,
        first_seq: EventSeq,
        events: &[(SessionEvent, i64)],
        retire: Option<Retire>,
        durability: Durability,
    ) -> Result<(), SessionError> {
        if self.fault == Fault::StampAppend
            && events
                .iter()
                .any(|(e, _)| matches!(e, SessionEvent::ResumeAttempted { .. }))
        {
            return Err(SessionError::Storage("disk full: stamp refused".into()));
        }
        self.inner
            .append_batch(session_id, first_seq, events, retire, durability)
            .await
    }
    async fn load_all_events(
        &self,
        session_id: &SessionKey,
    ) -> Result<Vec<alephcore::session::SessionEventRecord>, SessionError> {
        self.inner.load_all_events(session_id).await
    }
    async fn load_events_range(
        &self,
        session_id: &SessionKey,
        from: Option<EventSeq>,
        to: Option<EventSeq>,
    ) -> Result<Vec<alephcore::session::SessionEventRecord>, SessionError> {
        if self.fault == Fault::TailRead {
            return Err(SessionError::Storage("i/o error: tail read refused".into()));
        }
        self.inner.load_events_range(session_id, from, to).await
    }
    async fn load_head_seq(&self, session_id: &SessionKey) -> Result<EventSeq, SessionError> {
        self.inner.load_head_seq(session_id).await
    }
    async fn retire_from(
        &self,
        session_id: &SessionKey,
        from_seq: EventSeq,
    ) -> Result<usize, SessionError> {
        self.inner.retire_from(session_id, from_seq).await
    }
    async fn is_retired(
        &self,
        session_id: &SessionKey,
        seq: EventSeq,
    ) -> Result<bool, SessionError> {
        self.inner.is_retired(session_id, seq).await
    }
    async fn load_run_markers(
        &self,
    ) -> Result<Vec<(SessionKey, alephcore::session::store::MarkerSlice)>, SessionError> {
        self.inner.load_run_markers().await
    }
    async fn load_rows(
        &self,
        session_id: &SessionKey,
    ) -> Result<Vec<alephcore::session::store::DecodedRow>, SessionError> {
        self.inner.load_rows(session_id).await
    }
    async fn retire_record(
        &self,
        session_id: &SessionKey,
        seq: EventSeq,
    ) -> Result<bool, SessionError> {
        self.inner.retire_record(session_id, seq).await
    }
}

/// §5.1's closed side: a stamp that does not land REFUSES the resume. The
/// alternative — warn and retrigger anyway — is a resume the next boot cannot
/// count, i.e. the unbounded loop the stamp exists to close. Pinned at the
/// effect: the refusal is filed under its own word, the adapter is never
/// called, and nothing pretends the run was abandoned either.
#[tokio::test]
async fn a_stamp_that_does_not_land_refuses_the_resume_without_retriggering() {
    let inner = store();
    let sid = SessionKey::main("stamp-refused-agent");
    seed_interrupted_run(&inner, &sid).await;
    let store: Arc<dyn SessionEventStore> = Arc::new(FaultingStore {
        inner: inner.clone(),
        fault: Fault::StampAppend,
    });

    let adapter = Arc::new(RecordingAdapter::new());
    let calls = adapter.calls.clone();
    let registry = registry_with_agent(sid.agent_id()).await;
    let coordinator = Arc::new(ResumeCoordinator::new(
        store,
        ResumeConfig::default(),
        adapter as Arc<dyn ExecutionAdapter>,
        registry,
        sessions(),
        test_bus(),
    ));
    let report = coordinator.resume_interrupted_runs().await;

    assert_eq!(
        (report.scanned, report.resumed, report.abandoned),
        (1, 0, 0)
    );
    assert_eq!(report.refused.len(), 1, "{:?}", report.refused);
    let (refused_sid, refusal) = &report.refused[0];
    assert_eq!(refused_sid, &sid);
    assert!(
        matches!(
            refusal,
            alephcore::gateway::ResumeRefusal::IntentStampFailed(_)
        ),
        "filed under its own word, not as a retrigger or repair failure: {refusal:?}"
    );
    assert_eq!(refusal.reason(), "intent_stamp_failed");
    assert!(
        calls.lock().await.is_empty(),
        "a resume without its stamp must not be dispatched"
    );

    let all = inner.load_all_events(&sid).await.unwrap();
    assert!(
        all.iter().any(|r| matches!(&r.event, SessionEvent::ToolError { call_id, .. } if call_id == "dangling-1")),
        "the boundary repair before the stamp still landed"
    );
    assert!(
        !all.iter().any(|r| matches!(
            &r.event,
            SessionEvent::RunFinished {
                outcome: RunOutcome::Abandoned,
                ..
            }
        )),
        "a refused stamp is not an abandonment: the run stays resumable"
    );
    assert!(
        !all.iter()
            .any(|r| matches!(r.event, SessionEvent::ResumeAttempted { .. })),
        "the refused stamp is not in the log"
    );
}

/// A Chat-tier channel's policy is a pair of RESTRICTIVE inputs, and both fail
/// OPEN when missing: `role_is_operator(None) == true`, and an absent channel
/// `ToolPermissionsConfig` merges no deny layer. The boot coordinator used to
/// build a resumed run's metadata from an empty `HashMap`, so a killed daemon
/// resurrected a guest-tier Telegram run as an unwatched **operator** with no
/// deny layer. A channel continuation now enforces a guest floor and reads
/// additional denies from the live channel policy projection.
///
/// This is the only test in this binary that installs the process-wide
/// projection. The unattended sibling below has no origin route and does not
/// read it.
#[tokio::test]
async fn resumed_channel_run_reinherits_the_channels_guest_clamp_and_deny_layer() {
    use alephcore::gateway::channel_policy::{
        install_channel_policy_projection, ChannelPolicyProjection,
    };
    use alephcore::gateway::execution_engine::{CHANNEL_TOOL_PERMISSIONS_KEY, UNATTENDED_KEY};
    use alephcore::routing::session_key::DmScope;

    let store = store();
    let sid = SessionKey::dm("main", "telegram", "peer-1", DmScope::PerChannelPeer);
    seed_interrupted_run(&store, &sid).await;

    let adapter = Arc::new(RecordingAdapter::new());
    let calls = adapter.calls.clone();
    let registry = registry_with_agent(sid.agent_id()).await;

    // The session was born on Telegram — the same stamp `execute` writes on a
    // session's first inbound message, and the seam `origin_route` reads back.
    let agent = registry
        .get(sid.agent_id())
        .await
        .expect("agent registered");
    agent
        .ensure_session(&sid)
        .await
        .expect("seed Telegram session");
    agent
        .set_session_source_channel(&sid, "telegram", Some("chat-42"))
        .await;

    // Boot can restore conversations for declared channels before their
    // transports start. Use the same policy projection and install path.
    let projection = Arc::new(ChannelPolicyProjection::default());
    projection.project_cold_declaration(
        "telegram",
        &serde_json::json!({
            "permission_level": "chat",
            "tool_permissions": { "default": "allow", "overrides": { "bash_exec": "deny" } }
        }),
    );
    install_channel_policy_projection(projection);

    let coordinator = Arc::new(ResumeCoordinator::new(
        store.clone(),
        ResumeConfig::default(),
        adapter as Arc<dyn ExecutionAdapter>,
        registry,
        sessions(),
        test_bus(),
    ));
    let report = coordinator.resume_interrupted_runs().await;
    assert_eq!(report.resumed, 1);

    let calls = calls.lock().await;
    assert_eq!(calls.len(), 1);
    let metadata = &calls[0].1;

    assert_eq!(
        metadata.get("caller_role").map(String::as_str),
        Some("guest"),
        "a resumed Chat-tier channel run must not come back as an operator"
    );
    let perms = metadata
        .get(CHANNEL_TOOL_PERMISSIONS_KEY)
        .expect("the channel deny layer must survive the restart");
    let perms: serde_json::Value = serde_json::from_str(perms).expect("serialized channel policy");
    assert_eq!(perms["overrides"]["bash_exec"], "deny", "{perms}");
    // The origin route is what makes an approval deliverable, so the run stays
    // attended (the human on the other end of Telegram can answer it).
    assert_eq!(
        metadata.get("channel_id").map(String::as_str),
        Some("telegram")
    );
    assert_eq!(
        metadata.get("conversation_id").map(String::as_str),
        Some("chat-42")
    );
    assert!(!metadata.contains_key(UNATTENDED_KEY));
}

/// The other half of the same rule: a session with no routable origin (the
/// Panel's `gui:chat`, or an origin conversation that was never captured) has
/// nowhere to deliver an approval card that a boot scan's re-trigger raises.
/// Mark it `unattended` so confirm-gated tools fail CLOSED instead of publishing
/// into the void and parking on the 120 s approval timeout.
#[tokio::test]
async fn resumed_run_with_no_routable_origin_is_marked_unattended() {
    use alephcore::gateway::execution_engine::UNATTENDED_KEY;

    let store = store();
    let sid = SessionKey::main("main");
    seed_interrupted_run(&store, &sid).await;

    let adapter = Arc::new(RecordingAdapter::new());
    let calls = adapter.calls.clone();
    let registry = registry_with_agent(sid.agent_id()).await;

    let coordinator = Arc::new(ResumeCoordinator::new(
        store.clone(),
        ResumeConfig::default(),
        adapter as Arc<dyn ExecutionAdapter>,
        registry,
        sessions(),
        test_bus(),
    ));
    assert_eq!(coordinator.resume_interrupted_runs().await.resumed, 1);

    let calls = calls.lock().await;
    let metadata = &calls[0].1;
    assert_eq!(
        metadata.get(UNATTENDED_KEY).map(String::as_str),
        Some("true")
    );
    // No origin channel ⇒ no channel clamp to re-derive; the Panel's own
    // operator semantics are unchanged.
    assert!(!metadata.contains_key("caller_role"));
}

/// Adapter that publishes one frame through whatever emitter it is handed,
/// standing in for the real engine's `RunAccepted`.
struct EmittingAdapter;

#[async_trait]
impl ExecutionAdapter for EmittingAdapter {
    async fn execute(
        &self,
        request: RunRequest,
        _agent: Arc<AgentInstance>,
        emitter: Arc<dyn EventEmitter + Send + Sync>,
    ) -> Result<(), ExecutionError> {
        emitter
            .emit(alephcore::gateway::StreamEvent::RunAccepted {
                run_id: request.run_id.clone(),
                session_key: request.session_key.to_key_string(),
                accepted_at: "0".to_string(),
            })
            .await
            .expect("emit");
        Ok(())
    }

    async fn cancel(&self, run_id: &str) -> Result<(), ExecutionError> {
        Err(ExecutionError::RunNotFound(run_id.to_string()))
    }

    async fn get_status(&self, _run_id: &str) -> Option<RunStatus> {
        None
    }

    async fn active_run_count(&self) -> usize {
        0
    }
}

/// The event bus is a mandatory constructor input (no `Option` escape hatch
/// that could re-introduce the collect-and-drop shape); tests that don't care
/// about frames use this throwaway bus with no subscribers.
fn test_bus() -> Arc<alephcore::gateway::event_bus::GatewayEventBus> {
    Arc::new(alephcore::gateway::event_bus::GatewayEventBus::new())
}

/// A crash-recovered run must be visible to, and stoppable from, the UIs.
///
/// Asserted at the CONSUMER end (a bus subscriber), not by inspecting which
/// emitter was constructed. `RunAccepted` is load-bearing twice over: it seeds
/// `event_visibility::EventVisibilityIndex`, which fail-closed-drops every
/// later frame of a run it never saw accepted, and it is the only carrier of
/// the `run_id` that `chat.abort` / `agent.cancel` require. The
/// pre-mandatory-bus shape (a bare `CollectingEventEmitter`) lit the sidebar
/// up (the run
/// registry broadcasts `RunningSetChanged` regardless) while the transcript
/// stayed empty and no UI could stop the run.
#[tokio::test]
async fn a_resumed_run_reaches_the_gateway_bus() {
    let store = store();
    let sid = SessionKey::main("main");
    seed_interrupted_run(&store, &sid).await;

    let bus = Arc::new(alephcore::gateway::event_bus::GatewayEventBus::new());
    let mut rx = bus.subscribe_typed();

    let coordinator = Arc::new(ResumeCoordinator::new(
        store.clone(),
        ResumeConfig::default(),
        Arc::new(EmittingAdapter) as Arc<dyn ExecutionAdapter>,
        registry_with_agent(sid.agent_id()).await,
        sessions(),
        bus,
    ));
    assert_eq!(coordinator.resume_interrupted_runs().await.resumed, 1);

    let mut saw_accepted = None;
    while let Ok(frame) = rx.try_recv() {
        if let alephcore::gateway::events::frame::GatewayEventFrame::RunAccepted {
            run_id,
            session_key,
            ..
        } = frame
        {
            saw_accepted = Some((run_id, session_key));
            break;
        }
    }
    let (run_id, session_key) = saw_accepted
        .expect("the resumed run must publish RunAccepted on the bus, not into a collector");
    assert!(
        !run_id.is_empty(),
        "chat.abort has no other way to address this run"
    );
    assert_eq!(session_key, sid.to_key_string());
}

/// An adapter that reports one session as having a run in flight right now —
/// the shape the real engine presents while the owning scheduler is mid-turn on
/// a session the boot scan is walking past.
struct RunningAdapter {
    running: String,
}

#[async_trait]
impl ExecutionAdapter for RunningAdapter {
    async fn execute(
        &self,
        _request: RunRequest,
        _agent: Arc<AgentInstance>,
        _emitter: Arc<dyn EventEmitter + Send + Sync>,
    ) -> Result<(), ExecutionError> {
        panic!("a session with its own scheduler must never be re-dispatched here");
    }

    async fn cancel(&self, run_id: &str) -> Result<(), ExecutionError> {
        Err(ExecutionError::RunNotFound(run_id.to_string()))
    }

    async fn get_status(&self, _run_id: &str) -> Option<RunStatus> {
        None
    }

    async fn active_run_count(&self) -> usize {
        1
    }

    fn running_sessions(&self) -> Vec<String> {
        vec![self.running.clone()]
    }
}

/// The two facts the delegated arm may have written, counted off the log so
/// both halves of this pair of tests read the same pair.
async fn repair_marks(store: &Arc<dyn SessionEventStore>, sid: &SessionKey) -> (usize, usize) {
    let all = store.load_all_events(sid).await.expect("load");
    let errors = all
        .iter()
        .filter(|r| {
            matches!(&r.event, SessionEvent::ToolError { call_id, .. } if call_id == "dangling-1")
        })
        .count();
    let closers = all
        .iter()
        .filter(|r| {
            matches!(
                &r.event,
                SessionEvent::RunFinished { run_id, outcome, .. }
                    if run_id == "run-1" && *outcome == RunOutcome::Abandoned
            )
        })
        .count();
    (errors, closers)
}

/// C9: handing recovery back to the scheduler that owns a session is not the
/// same as handing back its LOG. The dispatcher / cron / heartbeat decides
/// whether the work is redone; only a reader of the log can answer the calls
/// the crash left dangling and close the marker it left open.
///
/// Asserted as effects on the log (判据 #4): the old arm called a closer that
/// minted a `delegated-<uuid>` matching no `RunStarted`, and repaired nothing
/// at all — so the next attempt's replay silently dropped the orphan `tool_use`
/// and every later boot re-classified the session `Interrupted`.
#[tokio::test]
async fn a_delegated_session_is_repaired_and_its_own_marker_closed() {
    let store = store();
    let sid = SessionKey::task("main", "cron", "daily-summary");
    seed_interrupted_run(&store, &sid).await;

    let adapter = Arc::new(RecordingAdapter::new());
    let calls = adapter.calls.clone();
    let registry = registry_with_agent(sid.agent_id()).await;

    let report = Arc::new(ResumeCoordinator::new(
        store.clone(),
        ResumeConfig::default(),
        adapter as Arc<dyn ExecutionAdapter>,
        registry,
        sessions(),
        test_bus(),
    ))
    .resume_interrupted_runs()
    .await;

    assert_eq!(report.delegated, 1, "{report:?}");
    assert_eq!(
        report.resumed, 0,
        "the owning scheduler re-dispatches, not us"
    );
    assert_eq!(report.busy, 0);
    assert!(report.refused.is_empty(), "{:?}", report.refused);

    let (errors, closers) = repair_marks(&store, &sid).await;
    assert_eq!(errors, 1, "the dangling call was answered before hand-back");
    assert_eq!(
        closers, 1,
        "the marker was closed with the open run's OWN id, so no later boot re-classifies it"
    );
    assert!(
        calls.lock().await.is_empty(),
        "the resume scan must not dispatch a session it delegated"
    );
}

/// The same hand-back while the owning scheduler has a live turn on the
/// session: both writes are appends, and a `RunFinished` landing in the middle
/// of a running turn makes that turn's real finish read as `FinishWithoutStart`
/// forever. `busy` is the honest count — nothing was handed back and nothing
/// was written.
#[tokio::test]
async fn a_delegated_session_the_engine_is_running_is_left_alone() {
    let store = store();
    let sid = SessionKey::task("main", "cron", "hourly-digest");
    seed_interrupted_run(&store, &sid).await;
    let before = store.load_all_events(&sid).await.expect("load").len();

    let adapter = Arc::new(RunningAdapter {
        running: sid.to_key_string(),
    });
    let registry = registry_with_agent(sid.agent_id()).await;

    let report = Arc::new(ResumeCoordinator::new(
        store.clone(),
        ResumeConfig::default(),
        adapter as Arc<dyn ExecutionAdapter>,
        registry,
        sessions(),
        test_bus(),
    ))
    .resume_interrupted_runs()
    .await;

    assert_eq!(report.busy, 1, "{report:?}");
    assert_eq!(report.delegated, 0, "nothing was handed back");
    assert_eq!(
        (0, 0),
        repair_marks(&store, &sid).await,
        "a live turn's log gets neither the repair nor the closer"
    );
    assert_eq!(
        before,
        store.load_all_events(&sid).await.expect("load").len(),
        "not one append while somebody else is writing"
    );
}

/// The delegated arm's twin on a session with no scheduler of its own (F28).
/// The scan runs while the gateway is already accepting requests, so a new
/// inbound message can open a run on a candidate between the marker load and
/// its turn in the fan-out. The coordinator would then reduce that LIVE run as
/// the open one, append a `ToolError` for its in-flight call, stamp it, and
/// queue a duplicate retrigger. `RunningAdapter::execute` panics, so a
/// retrigger alone would fail this test; the log count catches the appends.
#[tokio::test]
async fn an_interrupted_session_the_engine_is_running_is_left_alone() {
    let store = store();
    let sid = SessionKey::main("main");
    seed_interrupted_run(&store, &sid).await;
    let before = store.load_all_events(&sid).await.expect("load").len();

    let adapter = Arc::new(RunningAdapter {
        running: sid.to_key_string(),
    });
    let report = Arc::new(ResumeCoordinator::new(
        store.clone(),
        ResumeConfig::default(),
        adapter as Arc<dyn ExecutionAdapter>,
        registry_with_agent(sid.agent_id()).await,
        sessions(),
        test_bus(),
    ))
    .resume_interrupted_runs()
    .await;

    assert_eq!((report.busy, report.resumed), (1, 0), "{report:?}");
    assert_eq!(
        before,
        store.load_all_events(&sid).await.expect("load").len(),
        "neither a repair nor a stamp lands in a live run's log"
    );
}

/// The third face of the same gate: a marker-less unanswered seed on a session
/// the engine has since started a run on. The run IS the answer being written;
/// a `ResumeAttempted` stamp and a second dispatch on top of it are the
/// duplicate the gate exists to stop.
#[tokio::test]
async fn an_unanswered_seed_on_a_session_the_engine_is_running_is_left_alone() {
    let store = store();
    let sid = SessionKey::main("unanswered-running");
    let tid = TurnId::new_v4();
    let at = now_ms();
    store
        .append(
            &sid,
            1,
            &SessionEvent::TurnStarted {
                turn_id: tid,
                trigger: alephcore::session::events::TurnTrigger::UserMessage,
                at,
            },
            at,
        )
        .await
        .unwrap();
    store
        .append(&sid, 2, &seeded_user(tid, "hello?", at + 1), at + 1)
        .await
        .unwrap();
    let sessions = sessions();
    sessions.get_or_create(&sid).await.unwrap();

    let adapter = Arc::new(RunningAdapter {
        running: sid.to_key_string(),
    });
    let report = Arc::new(ResumeCoordinator::new(
        store.clone(),
        ResumeConfig::default(),
        adapter as Arc<dyn ExecutionAdapter>,
        registry_with_agent(sid.agent_id()).await,
        sessions,
        test_bus(),
    ))
    .resume_interrupted_runs()
    .await;

    assert_eq!((report.busy, report.resumed), (1, 0), "{report:?}");
    assert!(
        stamps(&store, &sid).await.is_empty(),
        "no stamp lands in a live run's log"
    );
}

// ---- §5.2 Unanswered: the seed→RunStarted window ---------------------------

/// A `UserMessage` with no marker around it, exactly as `seed_session` writes
/// it before the run's own `RunStarted`.
fn seeded_user(tid: TurnId, text: &str, at: i64) -> SessionEvent {
    SessionEvent::UserMessage {
        turn_id: tid,
        content: alephcore::session::events::MessageContent {
            text: text.into(),
            blocks: vec![],
            thinking: None,
            thinking_signature: None,
        },
        at,
        synthetic: false,
        author_user_id: None,
    }
}

/// Every `ResumeAttempted` stamp in the log, in seq order, as `(target,
/// attempt)`.
async fn stamps(store: &Arc<dyn SessionEventStore>, sid: &SessionKey) -> Vec<(EventSeq, u32)> {
    store
        .load_all_events(sid)
        .await
        .expect("load")
        .iter()
        .filter_map(|r| match &r.event {
            SessionEvent::ResumeAttempted { target, attempt } => Some((*target, *attempt)),
            _ => None,
        })
        .collect()
}

/// §5.2 + I1 ruling: a seeded message no run ever answered, in a session with
/// no run marker at all AND no `SeedProvenance` carrier (an old-binary seed, a
/// steered or backfilled message). The activity window finds it, but nothing
/// typed says where it came from, so "no carrier" cannot be told apart from "a
/// telecom inbound that crashed before its `RunStarted`". Missing provenance is
/// not proof of ordinary: the candidate is refused under its provenance word with
/// NOTHING written (no stamp, no repair, no abandon) and nothing dispatched.
#[tokio::test]
async fn an_unanswered_seed_without_typed_provenance_is_refused_untouched() {
    let store = store();
    let sid = SessionKey::main("unanswered-agent");
    let tid = TurnId::new_v4();
    let at = now_ms();
    store
        .append(
            &sid,
            1,
            &SessionEvent::TurnStarted {
                turn_id: tid,
                trigger: alephcore::session::events::TurnTrigger::UserMessage,
                at,
            },
            at,
        )
        .await
        .unwrap();
    store
        .append(&sid, 2, &seeded_user(tid, "hello?", at + 1), at + 1)
        .await
        .unwrap();
    let sessions = sessions();
    // The row `execute()` creates before seeding — what puts it in the window.
    sessions.get_or_create(&sid).await.unwrap();
    let adapter = Arc::new(RecordingAdapter::new());
    let calls = adapter.calls.clone();
    let c = Arc::new(ResumeCoordinator::new(
        store.clone(),
        ResumeConfig::default(),
        adapter as Arc<dyn ExecutionAdapter>,
        registry_with_agent(sid.agent_id()).await,
        sessions,
        test_bus(),
    ));
    let r = c.resume_interrupted_runs().await;
    assert_eq!(
        (r.scanned, r.resumed, r.abandoned, r.unsnapshotted),
        (1, 0, 0, 0),
        "refused, not resumed, not abandoned ({r:?})"
    );
    assert_eq!(r.refused.len(), 1, "{:?}", r.refused);
    assert_eq!(r.refused[0].0, sid);
    assert_eq!(r.refused[0].1.reason(), "telecom_provenance_legacy");
    assert!(calls.lock().await.is_empty(), "nothing dispatched");
    let all = store.load_all_events(&sid).await.unwrap();
    assert_eq!(all.len(), 2, "log untouched: {all:?}");
    assert!(stamps(&store, &sid).await.is_empty(), "no intent stamp");
}

/// The shape the SECOND boot sees: `[.., RunFinished, UserMessage]` after a
/// finished `Ordinary` run. The finished run's marker is NOT carried over to
/// the next message (a later message may be a different origin), so the tail
/// is still refused — on every boot, writing nothing, never stamping — and
/// stays refused until the recency filter abandons it.
#[tokio::test]
async fn an_unanswered_seed_after_an_ordinary_run_is_still_refused_on_every_boot() {
    let store = store();
    let sid = SessionKey::main("unanswered-stamped-agent");
    let tid = TurnId::new_v4();
    let at = now_ms();
    let events: Vec<SessionEvent> = vec![
        SessionEvent::RunStarted {
            workspace_evidence: None,
            run_id: "run-0".into(),
            at,
            project_root: None,
            envelope: None,
            telecom_provenance: PersistedTelecomMarker::Ordinary,
        },
        SessionEvent::RunFinished {
            run_id: "run-0".into(),
            outcome: RunOutcome::Completed,
            at: at + 1,
        },
        SessionEvent::TurnStarted {
            turn_id: tid,
            trigger: alephcore::session::events::TurnTrigger::UserMessage,
            at: at + 2,
        },
        seeded_user(tid, "still there?", at + 3),
    ];
    for (i, ev) in events.iter().enumerate() {
        store
            .append(&sid, i as EventSeq + 1, ev, at + i as i64)
            .await
            .unwrap();
    }
    let sessions = sessions();
    sessions.get_or_create(&sid).await.unwrap();
    let adapter = Arc::new(RecordingAdapter::new());
    let calls = adapter.calls.clone();
    let registry = registry_with_agent(sid.agent_id()).await;
    let boot = || {
        Arc::new(ResumeCoordinator::new(
            store.clone(),
            ResumeConfig::default(),
            adapter.clone() as Arc<dyn ExecutionAdapter>,
            registry.clone(),
            sessions.clone(),
            test_bus(),
        ))
    };

    for n in 1..=2 {
        let r = boot().resume_interrupted_runs().await;
        assert_eq!(
            (r.scanned, r.resumed, r.abandoned),
            (1, 0, 0),
            "boot {n}: {r:?}"
        );
        assert_eq!(r.refused.len(), 1, "boot {n}: {:?}", r.refused);
        assert_eq!(r.refused[0].1.reason(), "telecom_provenance_legacy");
        assert!(stamps(&store, &sid).await.is_empty(), "boot {n}: no stamp");
        assert_eq!(store.load_all_events(&sid).await.unwrap().len(), 4);
    }
    assert!(calls.lock().await.is_empty());
}

/// Ordering witness (C2): an unanswered tail that has ALREADY spent
/// `max_attempts` stamps would be abandoned by the attempt gate — a log write
/// plus a user notice. The provenance gate runs first, so it is refused with
/// the log byte-for-byte as it was: the cap never gets to act on a candidate
/// whose origin is unproven.
#[tokio::test]
async fn an_unanswered_seed_at_the_cap_is_refused_before_the_attempt_gate() {
    let store = store();
    let sid = SessionKey::main("unanswered-capped-agent");
    let tid = TurnId::new_v4();
    let at = now_ms();
    store
        .append(&sid, 1, &seeded_user(tid, "hello?", at), at)
        .await
        .unwrap();
    let max_attempts = ResumeConfig::default().max_attempts;
    for attempt in 1..=max_attempts {
        store
            .append(
                &sid,
                1 + EventSeq::from(attempt),
                &SessionEvent::ResumeAttempted { target: 1, attempt },
                at + i64::from(attempt),
            )
            .await
            .unwrap();
    }
    let before = store.load_all_events(&sid).await.unwrap().len();
    let sessions = sessions();
    sessions.get_or_create(&sid).await.unwrap();
    let adapter = Arc::new(RecordingAdapter::new());
    let calls = adapter.calls.clone();
    let r = Arc::new(ResumeCoordinator::new(
        store.clone(),
        ResumeConfig::default(),
        adapter as Arc<dyn ExecutionAdapter>,
        registry_with_agent(sid.agent_id()).await,
        sessions,
        test_bus(),
    ))
    .resume_interrupted_runs()
    .await;
    assert_eq!((r.scanned, r.resumed, r.abandoned), (1, 0, 0), "{r:?}");
    assert_eq!(r.refused.len(), 1, "{:?}", r.refused);
    assert_eq!(r.refused[0].1.reason(), "telecom_provenance_legacy");
    assert!(calls.lock().await.is_empty(), "nothing re-triggered");
    assert_eq!(
        store.load_all_events(&sid).await.unwrap().len(),
        before,
        "no closer, no note, no further stamp"
    );
}

/// §5.2's closed side: a tail that cannot be read is "I cannot tell whether
/// the last message was answered", filed under its own word — not a repair
/// failure (none was attempted), not `skipped` (nothing was decided), and
/// nothing is stamped or dispatched on a question with no answer.
#[tokio::test]
async fn a_tail_that_cannot_be_read_refuses_without_stamping_or_retriggering() {
    let inner = store();
    let sid = SessionKey::main("tail-refused-agent");
    let tid = TurnId::new_v4();
    let at = now_ms();
    inner
        .append(
            &sid,
            1,
            &SessionEvent::TurnStarted {
                turn_id: tid,
                trigger: alephcore::session::events::TurnTrigger::UserMessage,
                at,
            },
            at,
        )
        .await
        .unwrap();
    inner
        .append(&sid, 2, &seeded_user(tid, "hello?", at + 1), at + 1)
        .await
        .unwrap();
    let store: Arc<dyn SessionEventStore> = Arc::new(FaultingStore {
        inner: inner.clone(),
        fault: Fault::TailRead,
    });
    let sessions = sessions();
    sessions.get_or_create(&sid).await.unwrap();
    let adapter = Arc::new(RecordingAdapter::new());
    let calls = adapter.calls.clone();
    let report = Arc::new(ResumeCoordinator::new(
        store,
        ResumeConfig::default(),
        adapter as Arc<dyn ExecutionAdapter>,
        registry_with_agent(sid.agent_id()).await,
        sessions,
        test_bus(),
    ))
    .resume_interrupted_runs()
    .await;

    assert_eq!(
        (
            report.scanned,
            report.resumed,
            report.skipped,
            report.abandoned
        ),
        (1, 0, 0, 0),
        "{report:?}"
    );
    assert_eq!(report.refused.len(), 1, "{:?}", report.refused);
    let (refused_sid, refusal) = &report.refused[0];
    assert_eq!(refused_sid, &sid);
    assert!(
        matches!(
            refusal,
            alephcore::gateway::ResumeRefusal::TailReadFailed(_)
        ),
        "filed under its own word, not as a repair failure: {refusal:?}"
    );
    assert_eq!(refusal.reason(), "tail_read_failed");
    assert!(
        calls.lock().await.is_empty(),
        "an unanswerable question must not be dispatched"
    );
    assert!(stamps(&inner, &sid).await.is_empty(), "nothing was stamped");
    assert_eq!(
        inner.load_all_events(&sid).await.unwrap().len(),
        2,
        "not one append on a log nobody could read"
    );
}

/// Criterion #8 at the resume face, with the real store: a session whose
/// marker row this build cannot decode is refused under its own kind — filed
/// as `log_inconsistent` with the undecodable-record contradiction, never
/// read as "no markers" and never as clean — while its neighbour, interrupted
/// and decodable, is resumed exactly as before. The whole scan used to fail
/// on the first such row, refusing every session at once.
#[tokio::test]
async fn an_undecodable_marker_row_refuses_only_its_own_session_at_the_resume_face() {
    use alephcore::session::reduction::LogContradiction;

    let conn = rusqlite::Connection::open_in_memory().unwrap();
    migrate_add_session_events(&conn).unwrap();
    let concrete = Arc::new(SqliteEventStore::new(conn));
    let store: Arc<dyn SessionEventStore> = concrete.clone();
    let bad = SessionKey::main("undecodable-marker-agent");
    let good = SessionKey::main("decodable-neighbour-agent");
    seed_interrupted_run(&store, &bad).await;
    seed_interrupted_run(&store, &good).await;
    // A marker row with an outcome word this build's `RunOutcome` does not
    // know: a `run_finished` written by a newer build, inserted RAW — past
    // `encode_row`, exactly as it would sit on disk.
    concrete
        .insert_raw_row_for_test(
            &bad,
            99,
            "run_finished",
            r#"{"type":"run_finished","run_id":"run-1","outcome":"from_the_future","at":1}"#,
        )
        .await;

    let sessions = sessions();
    for sid in [&bad, &good] {
        sessions.get_or_create(sid).await.unwrap();
    }
    let adapter = Arc::new(RecordingAdapter::new());
    let calls = adapter.calls.clone();
    let report = Arc::new(ResumeCoordinator::new(
        store,
        ResumeConfig::default(),
        adapter as Arc<dyn ExecutionAdapter>,
        registry_with_agent(good.agent_id()).await,
        sessions,
        test_bus(),
    ))
    .resume_interrupted_runs()
    .await;

    assert_eq!(
        (report.scanned, report.resumed, report.skipped),
        (2, 1, 0),
        "{report:?}"
    );
    assert_eq!(
        report.refused,
        vec![(
            bad.clone(),
            alephcore::gateway::ResumeRefusal::LogInconsistent(
                LogContradiction::UndecodableRecord { seq: 99 }
            )
        )],
        "refused under its own kind, naming the row"
    );
    assert_eq!(report.refused[0].1.reason(), "log_inconsistent");
    let dispatched: Vec<String> = calls.lock().await.iter().map(|c| c.0.clone()).collect();
    assert_eq!(
        dispatched,
        vec![good.to_key_string()],
        "the neighbour resumed; the refused session was never dispatched"
    );
}

/// The verb's second face (criterion #9): `agent.resume` / `aleph-server
/// resume` on a session with no run marker asks the same §5.2 question and
/// answers it — fail-closed (I1 ruling): a marker-less tail carries no typed
/// provenance, so the manual verb reports it refused, writing nothing.
#[tokio::test]
async fn an_on_demand_resume_of_a_marker_less_unanswered_seed_is_refused_untouched() {
    let store = store();
    let sid = SessionKey::main("unanswered-on-demand-agent");
    let tid = TurnId::new_v4();
    let at = now_ms();
    store
        .append(
            &sid,
            1,
            &SessionEvent::TurnStarted {
                turn_id: tid,
                trigger: alephcore::session::events::TurnTrigger::UserMessage,
                at,
            },
            at,
        )
        .await
        .unwrap();
    store
        .append(&sid, 2, &seeded_user(tid, "hello?", at + 1), at + 1)
        .await
        .unwrap();
    let sessions = sessions();
    sessions.get_or_create(&sid).await.unwrap();
    let adapter = Arc::new(RecordingAdapter::new());
    let calls = adapter.calls.clone();
    let coordinator = ResumeCoordinator::new(
        store.clone(),
        ResumeConfig::default(),
        adapter as Arc<dyn ExecutionAdapter>,
        registry_with_agent(sid.agent_id()).await,
        sessions,
        test_bus(),
    );

    let report = coordinator
        .resume_session(&sid)
        .await
        .expect("markers readable");
    assert_eq!(
        (report.scanned, report.resumed, report.abandoned),
        (1, 0, 0),
        "{report:?}"
    );
    assert_eq!(report.refused.len(), 1, "{:?}", report.refused);
    assert_eq!(report.refused[0].1.reason(), "telecom_provenance_legacy");
    assert!(stamps(&store, &sid).await.is_empty(), "no intent stamp");
    assert_eq!(store.load_all_events(&sid).await.unwrap().len(), 2);
    assert!(calls.lock().await.is_empty(), "nothing dispatched");
}

// ---- I1 follow-up: the typed seed carrier ---------------------------------

/// `[TurnStarted, (SeedProvenance)?, UserMessage]` — exactly what
/// `seed_session` leaves when the process dies before `RunStarted`. The
/// carrier is bound to `carrier_turn` (the seed's own turn unless a test
/// wants a mismatched one). Returns the user message's seq.
async fn seed_unanswered_with_carrier(
    store: &Arc<dyn SessionEventStore>,
    sid: &SessionKey,
    carrier: Option<(Option<TurnId>, PersistedTelecomMarker)>,
) -> EventSeq {
    let at = now_ms();
    let events = unanswered_events(carrier, "pending", at);
    let last = events.len() as EventSeq;
    for (i, ev) in events.iter().enumerate() {
        store
            .append(sid, i as EventSeq + 1, ev, at + i as i64)
            .await
            .unwrap();
    }
    last
}

fn unanswered_events(
    carrier: Option<(Option<TurnId>, PersistedTelecomMarker)>,
    run_id: &str,
    at: i64,
) -> Vec<SessionEvent> {
    let tid = TurnId::new_v4();
    let mut events = vec![SessionEvent::TurnStarted {
        turn_id: tid,
        trigger: alephcore::session::events::TurnTrigger::UserMessage,
        at,
    }];
    if let Some((bound, telecom_provenance)) = carrier {
        events.push(SessionEvent::SeedProvenance {
            execution: Some(Box::new(alephcore::session::events::SeedExecution {
                run_id: run_id.into(),
                workspace: alephcore::session::events::WorkspaceEvidence::NoWorkspace,
                envelope: served(),
            })),
            local_only: false,
            handoff: None,
            turn_id: bound.unwrap_or(tid),
            source_run_id: None,
            telecom_provenance,
            loop_wakeup: None,
            at: at + 1,
        });
    }
    events.push(seeded_user(tid, "hello?", at + 2));
    events
}

fn feedback_seed(sid: &SessionKey, selected: bool, started: bool) -> Vec<SessionEvent> {
    let run_id = if selected { "selected" } else { "ordinary" };
    let mut events = unanswered_events(
        Some((None, PersistedTelecomMarker::Ordinary)),
        run_id,
        now_ms(),
    );
    // Multimodal seeding emits provenance before opening the turn.
    events.swap(0, 1);
    let marker = serde_json::json!({"type":"workspace_feedback", "selection":{"version":1,
        "items":[{"key":{"session":sid.to_key_string(),"kind":"sheet","id":"sheet"},
        "session_instance":"instance","revision":"1","component":"grid",
        "range":{"type":"cells","rows":["r1"],"columns":["c1"]}}]}});
    let Some(SessionEvent::UserMessage { content, .. }) = events.last_mut() else {
        unreachable!()
    };
    if !selected || started {
        content.text = marker.to_string();
        content
            .blocks
            .push(serde_json::json!({"type":"text","text":marker.to_string()}));
    }
    if selected {
        content.blocks.push(marker);
    }
    if started {
        events.push(SessionEvent::RunStarted {
            workspace_evidence: Some(alephcore::session::events::WorkspaceEvidence::NoWorkspace),
            run_id: run_id.into(),
            at: now_ms(),
            project_root: None,
            envelope: Some(served()),
            telecom_provenance: PersistedTelecomMarker::Ordinary,
        });
    }
    events
}

async fn append_feedback_events(
    store: &Arc<dyn SessionEventStore>,
    sid: &SessionKey,
    events: Vec<SessionEvent>,
) {
    let batch: Vec<_> = events.into_iter().map(|event| (event, now_ms())).collect();
    store
        .append_batch(sid, 1, &batch, None, Durability::Barrier)
        .await
        .unwrap();
}

#[tokio::test]
async fn feedback_recovery_requires_resubmission_after_restart_before_and_after_run_started() {
    for started in [false, true] {
        let sid = SessionKey::main("feedback");
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("events.sqlite");
        {
            let conn = rusqlite::Connection::open(&path).unwrap();
            migrate_add_session_events(&conn).unwrap();
            let writer: Arc<dyn SessionEventStore> = Arc::new(SqliteEventStore::new(conn));
            append_feedback_events(&writer, &sid, feedback_seed(&sid, true, started)).await;
        }
        // Reopen only durable events. No request, grant, or accepted turn survives.
        let reader: Arc<dyn SessionEventStore> = Arc::new(SqliteEventStore::new(
            rusqlite::Connection::open(&path).unwrap(),
        ));
        let (c, calls, _) = unanswered_coordinator(&reader, &sid).await;
        for manual in [false, true] {
            let report = if manual {
                c.resume_session(&sid).await.unwrap()
            } else {
                c.resume_interrupted_runs().await
            };
            assert_eq!(report.resumed, 0, "{report:?}");
            assert!(calls.lock().await.is_empty());
            assert_eq!(report.refused.len(), 1, "{report:?}");
            assert_eq!(
                report.refused[0].1.reason(),
                "workspace_feedback_requires_resubmission"
            );
            assert!(stamps(&reader, &sid).await.is_empty());
        }
    }
}

#[tokio::test]
async fn feedback_recovery_ignores_literal_json_attachments_and_closed_or_foreign_turns() {
    for started in [false, true] {
        let store = store();
        let sid = SessionKey::main("ordinary");
        let other = SessionKey::main("foreign");
        append_feedback_events(&store, &other, feedback_seed(&other, true, true)).await;
        let mut events = feedback_seed(&sid, true, true);
        events.push(SessionEvent::RunFinished {
            run_id: "selected".into(),
            outcome: RunOutcome::Completed,
            at: now_ms(),
        });
        events.extend(feedback_seed(&sid, false, started));
        append_feedback_events(&store, &sid, events).await;
        let (c, calls, _) = unanswered_coordinator(&store, &sid).await;
        let report = c.resume_session(&sid).await.unwrap();
        assert_eq!(report.resumed, 1, "{report:?}");
        assert_eq!(calls.lock().await.len(), 1);
    }
}

/// [`coordinator_with`] plus the session row `execute()` creates before
/// seeding — what puts an unanswered seed in the boot scan's activity window.
async fn unanswered_coordinator(
    store: &Arc<dyn SessionEventStore>,
    sid: &SessionKey,
) -> (
    Arc<ResumeCoordinator>,
    Arc<Mutex<Vec<Call>>>,
    Arc<Mutex<Vec<Option<TelecomPublicContext>>>>,
) {
    let adapter = Arc::new(RecordingAdapter::new());
    let calls = adapter.calls.clone();
    let telecom = adapter.telecom.clone();
    let sessions = sessions();
    sessions.get_or_create(sid).await.unwrap();
    let c = Arc::new(ResumeCoordinator::new(
        store.clone(),
        ResumeConfig::default(),
        adapter as Arc<dyn ExecutionAdapter>,
        registry_with_agent(sid.agent_id()).await,
        sessions,
        test_bus(),
    ));
    (c, calls, telecom)
}

#[tokio::test]
async fn interrupted_run_restores_local_only_from_run_started() {
    for restricted in [false, true] {
        let store = store();
        let sid = SessionKey::main("local-only-interrupted");
        let wire = serde_json::json!({"model":"aleph-test-model", "model_provider":"openai", "local_only": restricted});
        seed_interrupted_run_with_envelope(
            &store,
            &sid,
            Some(serde_json::from_value(wire).unwrap()),
        )
        .await;
        let (coordinator, calls, _) = unanswered_coordinator(&store, &sid).await;
        let report = coordinator.resume_interrupted_runs().await;
        assert_eq!(report.resumed, 1, "{report:?}");
        let calls = calls.lock().await;
        assert_eq!(calls.len(), 1);
        assert_eq!(
            calls[0].1.get("local_only").map(String::as_str),
            restricted.then_some("true")
        );
    }
}

#[tokio::test]
async fn unanswered_seed_restores_local_only_from_seed_provenance() {
    for restricted in [false, true] {
        let store = store();
        let sid = SessionKey::main("local-only-unanswered");
        let tid = TurnId::new_v4();
        let at = now_ms();
        let mut wire = serde_json::json!({
            "type": "seed_provenance",
            "execution":{"run_id":"pending", "workspace": {"kind":"no_workspace"}, "envelope":{"model_provider":"openai","model":"aleph-test-model", "local_only":restricted}},
            "turn_id": tid,
            "telecom_provenance": PersistedTelecomMarker::Ordinary,
            "at": at,
        });
        if restricted {
            wire["local_only"] = serde_json::json!(true);
        }
        let marker: SessionEvent = serde_json::from_value(wire).unwrap();
        store.append(&sid, 1, &marker, at).await.unwrap();
        store
            .append(&sid, 2, &seeded_user(tid, "hello?", at), at)
            .await
            .unwrap();
        let (coordinator, calls, _) = unanswered_coordinator(&store, &sid).await;
        let report = coordinator.resume_interrupted_runs().await;
        assert_eq!(report.resumed, 1, "{report:?}");
        let calls = calls.lock().await;
        assert_eq!(calls.len(), 1);
        assert_eq!(
            calls[0].1.get("local_only").map(String::as_str),
            restricted.then_some("true")
        );
    }
}

/// Ordinary current seed: resumes exactly as before the telecom gate —
/// stamped once, dispatched once, with NO public context.
#[tokio::test]
async fn an_unanswered_ordinary_seed_resumes_as_before() {
    let store = store();
    let sid = SessionKey::main("carrier-ordinary");
    let user_seq =
        seed_unanswered_with_carrier(&store, &sid, Some((None, PersistedTelecomMarker::Ordinary)))
            .await;
    let (c, calls, telecom) = unanswered_coordinator(&store, &sid).await;
    let r = c.resume_interrupted_runs().await;
    assert_eq!((r.scanned, r.resumed, r.abandoned), (1, 1, 0), "{r:?}");
    assert!(r.refused.is_empty(), "{:?}", r.refused);
    assert_eq!(calls.lock().await.len(), 1);
    assert_eq!(telecom.lock().await.as_slice(), &[None]);
    assert_eq!(stamps(&store, &sid).await, vec![(user_seq, 1)]);
}

/// Public current seed: the journaled Public origin is restored into the very
/// `RunRequest` the adapter receives (boot and manual verb alike).
#[tokio::test]
async fn an_unanswered_public_seed_restores_public_into_the_dispatched_request() {
    for manual in [false, true] {
        let store = store();
        let sid = SessionKey::main(format!("carrier-public-{manual}"));
        let user_seq =
            seed_unanswered_with_carrier(&store, &sid, Some((None, public_marker_json()))).await;
        let (c, calls, telecom) = unanswered_coordinator(&store, &sid).await;
        let r = if manual {
            c.resume_session(&sid).await.expect("resume_session")
        } else {
            c.resume_interrupted_runs().await
        };
        assert_eq!((r.resumed, r.abandoned), (1, 0), "manual={manual}: {r:?}");
        assert!(r.refused.is_empty(), "{:?}", r.refused);
        assert_eq!(calls.lock().await.len(), 1);
        let seen = telecom.lock().await;
        let ctx = seen[0].as_ref().expect("public context restored");
        assert_eq!(ctx.provenance().region(), "r");
        assert_eq!(ctx.provenance().binding_ref(), "b");
        assert_eq!(ctx.provenance().connection_generation(), 7);
        drop(seen);
        assert_eq!(stamps(&store, &sid).await, vec![(user_seq, 1)]);
    }
}

/// A carrier that cannot prove the seed — Unknown / Corrupt version, or one
/// bound to a DIFFERENT turn (a spoof/stale carrier) — is refused with the log
/// byte-for-byte as it was and nothing dispatched.
#[tokio::test]
async fn an_unproven_seed_carrier_refuses_untouched() {
    let mut cases: Vec<(&str, Option<(Option<TurnId>, PersistedTelecomMarker)>, &str)> = vec![
        (
            "other-turn",
            Some((Some(TurnId::new_v4()), PersistedTelecomMarker::Ordinary)),
            "telecom_provenance_legacy",
        ),
        (
            "explicit-legacy",
            Some((None, PersistedTelecomMarker::Legacy)),
            "telecom_provenance_legacy",
        ),
    ];
    for (name, marker, word) in refused_markers().into_iter().skip(1) {
        cases.push((name, Some((None, marker)), word));
    }
    for (name, carrier, word) in cases {
        for manual in [false, true] {
            let store = store();
            let sid = SessionKey::main(format!("carrier-refused-{name}-{manual}"));
            seed_unanswered_with_carrier(&store, &sid, carrier.clone()).await;
            let before = store.load_all_events(&sid).await.unwrap().len();
            let (c, calls, telecom) = unanswered_coordinator(&store, &sid).await;
            let r = if manual {
                c.resume_session(&sid).await.expect("resume_session")
            } else {
                c.resume_interrupted_runs().await
            };
            assert_eq!((r.resumed, r.abandoned), (0, 0), "{name}: {r:?}");
            assert_eq!(r.refused.len(), 1, "{name}: {:?}", r.refused);
            assert_eq!(r.refused[0].1.reason(), word, "{name}");
            assert!(calls.lock().await.is_empty(), "{name}: nothing dispatched");
            assert!(telecom.lock().await.is_empty());
            assert_eq!(store.load_all_events(&sid).await.unwrap().len(), before);
            assert!(stamps(&store, &sid).await.is_empty(), "{name}: no stamp");
        }
    }
}

/// The carrier is a seed-time fact, not a standing grant: after an Ordinary
/// seed resumed and finished, a LATER carrier-less message is still refused.
#[tokio::test]
async fn a_carrier_is_not_inherited_by_a_later_carrierless_message() {
    let store = store();
    let sid = SessionKey::main("carrier-not-inherited");
    let tid = TurnId::new_v4();
    let at = now_ms();
    let events = vec![
        SessionEvent::TurnStarted {
            turn_id: tid,
            trigger: alephcore::session::events::TurnTrigger::UserMessage,
            at,
        },
        SessionEvent::SeedProvenance {
            execution: None,
            local_only: false,
            handoff: None,
            turn_id: tid,
            source_run_id: None,
            telecom_provenance: PersistedTelecomMarker::Ordinary,
            loop_wakeup: None,
            at: at + 1,
        },
        seeded_user(tid, "first", at + 2),
        SessionEvent::RunStarted {
            workspace_evidence: None,
            run_id: "run-0".into(),
            at: at + 3,
            project_root: None,
            envelope: None,
            telecom_provenance: PersistedTelecomMarker::Ordinary,
        },
        SessionEvent::RunFinished {
            run_id: "run-0".into(),
            outcome: RunOutcome::Completed,
            at: at + 4,
        },
        seeded_user(TurnId::new_v4(), "second", at + 5),
    ];
    for (i, ev) in events.iter().enumerate() {
        store
            .append(&sid, i as EventSeq + 1, ev, at + i as i64)
            .await
            .unwrap();
    }
    let (c, calls, _t) = unanswered_coordinator(&store, &sid).await;
    let r = c.resume_interrupted_runs().await;
    assert_eq!((r.resumed, r.abandoned), (0, 0), "{r:?}");
    assert_eq!(r.refused.len(), 1, "{:?}", r.refused);
    assert_eq!(r.refused[0].1.reason(), "telecom_provenance_legacy");
    assert!(calls.lock().await.is_empty());
    assert_eq!(
        store.load_all_events(&sid).await.unwrap().len(),
        events.len()
    );
}

/// An adapter whose `execute` takes real time: every session at least `floor`,
/// ONE session `slow_delay`. The boot scan's fan-out is only observable
/// through runs that overlap: this wraps [`RecordingAdapter`] and records, per
/// call, when it entered and left, plus the high-water mark of calls in
/// flight at once. The floor is what makes the high-water mark a fact about
/// the cap rather than about spawn order — whichever two candidates hold the
/// permits first, both are still inside `execute` after `floor`.
///
/// The slow session is matched by its WHOLE key string, never by substring:
/// `agent:a:main` and `agent:b:main` share most of their bytes.
struct SlowAdapter {
    inner: RecordingAdapter,
    slow_key: String,
    slow_delay: Duration,
    floor: Duration,
    in_flight: AtomicUsize,
    max_in_flight: AtomicUsize,
    entries: Mutex<Vec<(String, Instant)>>,
    exits: Mutex<Vec<(String, Instant)>>,
}

impl SlowAdapter {
    fn new(slow: &SessionKey, slow_delay: Duration, floor: Duration) -> Self {
        Self {
            inner: RecordingAdapter::new(),
            slow_key: slow.to_key_string(),
            slow_delay,
            floor,
            in_flight: AtomicUsize::new(0),
            max_in_flight: AtomicUsize::new(0),
            entries: Mutex::new(Vec::new()),
            exits: Mutex::new(Vec::new()),
        }
    }

    async fn entries(&self) -> Vec<(String, Instant)> {
        self.entries.lock().await.clone()
    }

    async fn exits(&self) -> Vec<(String, Instant)> {
        self.exits.lock().await.clone()
    }

    fn max_in_flight(&self) -> usize {
        self.max_in_flight.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl ExecutionAdapter for SlowAdapter {
    async fn execute(
        &self,
        request: RunRequest,
        agent: Arc<AgentInstance>,
        emitter: Arc<dyn EventEmitter + Send + Sync>,
    ) -> Result<(), ExecutionError> {
        let key = request.session_key.to_key_string();
        let now = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        self.max_in_flight.fetch_max(now, Ordering::SeqCst);
        self.entries
            .lock()
            .await
            .push((key.clone(), Instant::now()));
        let delay = if key == self.slow_key {
            self.slow_delay
        } else {
            self.floor
        };
        tokio::time::sleep(delay).await;
        let result = self.inner.execute(request, agent, emitter).await;
        self.in_flight.fetch_sub(1, Ordering::SeqCst);
        self.exits.lock().await.push((key, Instant::now()));
        result
    }

    async fn cancel(&self, run_id: &str) -> Result<(), ExecutionError> {
        self.inner.cancel(run_id).await
    }

    async fn get_status(&self, run_id: &str) -> Option<RunStatus> {
        self.inner.get_status(run_id).await
    }

    async fn active_run_count(&self) -> usize {
        self.inner.active_run_count().await
    }
}

/// §8.1: the boot scan walks its candidates `[resume] max_concurrent` at a
/// time, so one slow resume does not hold every later candidate behind it.
///
/// Three interrupted sessions under a cap of 2: every resume takes at least
/// 300 ms and one (`b`) takes 2 s. The discriminating assertion is
/// `max_in_flight == 2`: a serial walk never has two runs in flight, an
/// unbounded fan-out reaches 3, and the 300 ms floor makes the 2 hold by
/// construction — whichever two candidates take the permits first (the store
/// orders groups by session id, but the test must not lean on that), both
/// are still running 300 ms later. The ordering assertions say the same
/// thing from the other side — the two fast sessions finish while the slow
/// one is still running — and the wall clock bound is a sanity ceiling on
/// the whole scan: measured on this host, fan-out 2.06–2.09 s (a and c
/// overlap b), serial 2.70 s (0.3 + 2 + 0.3 with `Semaphore::new(1)`), so
/// the bound alone cannot tell the shapes apart, which is why it is not the
/// only guard here. Under that same cap-1 mutation the permit order followed
/// the scheduler rather than the spawn order (c ran before b), and only
/// `max_in_flight` went red — the ordering assertions are the weaker pair.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn three_interrupted_sessions_resume_two_at_a_time_and_the_slow_one_does_not_block_the_rest()
{
    let store = store();
    let keys = ["a", "b", "c"].map(SessionKey::main);
    for k in &keys {
        seed_interrupted_run(&store, k).await;
    }
    let adapter = Arc::new(SlowAdapter::new(
        &keys[1],
        Duration::from_secs(2),
        Duration::from_millis(300),
    ));
    let registry = registry_with_agents(&["a", "b", "c"]).await;
    let cfg = ResumeConfig {
        max_concurrent: 2,
        ..ResumeConfig::default()
    };
    let coordinator = Arc::new(ResumeCoordinator::new(
        store,
        cfg,
        adapter.clone() as Arc<dyn ExecutionAdapter>,
        registry,
        sessions(),
        test_bus(),
    ));

    let t0 = Instant::now();
    let report = coordinator.resume_interrupted_runs().await;
    let elapsed = t0.elapsed();
    assert_eq!((report.scanned, report.resumed), (3, 3), "{report:?}");

    let key = |k: &str| SessionKey::main(k).to_key_string();
    let entered = adapter.entries().await;
    let exited = adapter.exits().await;
    let entered_at = |k: &str| {
        entered
            .iter()
            .find(|(s, _)| *s == key(k))
            .unwrap_or_else(|| panic!("{k} never reached the adapter: {entered:?}"))
            .1
    };
    let exited_at = |k: &str| {
        exited
            .iter()
            .find(|(s, _)| *s == key(k))
            .unwrap_or_else(|| panic!("{k} never left the adapter: {exited:?}"))
            .1
    };
    assert!(
        exited_at("a") < exited_at("b") && exited_at("c") < exited_at("b"),
        "a and c must finish before the 2 s session: {exited:?}"
    );
    assert!(
        entered_at("c") < exited_at("b"),
        "c must START while b is still running — a serial walk starts it after: \
         entries {entered:?} / exits {exited:?}"
    );
    assert!(
        elapsed < Duration::from_millis(3500),
        "the whole scan took {elapsed:?}; serial would be ≥ 2 s + everything else"
    );
    assert_eq!(adapter.max_in_flight(), 2, "the cap bounds the burst");
}

// ---------------------------------------------------------------------------
// §8.2(b): a queued task whose seed never reached the log
// ---------------------------------------------------------------------------

/// The `agent_tasks` row the engine writes BEFORE it seeds the session:
/// Main-lane, `running`, `task_prompt` = the user's input, `created_at` in
/// unix SECONDS (floored, so a seed appended in the same second already reads
/// as "at or after the row" — every test below writes the row first, the
/// production order). Left `running` so `reconcile_orphaned_tasks` — the boot
/// step that runs before the scan — flips it to `interrupted` the way a real
/// crash leaves it.
async fn orphan_task_row(db: &StateDatabase, sid: &SessionKey, prompt: &str) {
    orphan_task_row_keyed(db, &sid.to_key_string(), sid.agent_id(), prompt).await;
}

/// The same row with `parent_session_id` spelled by the caller: the store has
/// written more than one spelling of a session key over its life, and a row
/// carries whichever one it was given.
async fn orphan_task_row_keyed(
    db: &StateDatabase,
    parent_session_id: &str,
    agent_id: &str,
    prompt: &str,
) {
    let mut task = AgentTask::new(
        "run-orphan",
        parent_session_id,
        agent_id,
        prompt,
        RiskLevel::Low,
    );
    task.lane = Lane::Main;
    db.insert_agent_task(&task).await.unwrap();
    db.update_task_status(&task.id, TaskStatus::Running)
        .await
        .unwrap();
}

/// A session whose task row promised a run that never seeded: the log holds
/// only the `SessionWoken` the engine writes on wake — no `UserMessage`, no
/// `RunStarted` — and the row carries `prompt`.
async fn orphan_fixture(
    prompt: &str,
) -> (Arc<dyn SessionEventStore>, Arc<StateDatabase>, SessionKey) {
    let store = store();
    let sid = SessionKey::main("orphan");
    let db = Arc::new(StateDatabase::in_memory().unwrap());
    orphan_task_row(&db, &sid, prompt).await;
    let at = now_ms();
    store
        .append(
            &sid,
            1,
            &SessionEvent::SessionWoken { at, prior_head: 0 },
            at,
        )
        .await
        .unwrap();
    (store, db, sid)
}

/// Every `SystemMessage` in the session's log, in seq order.
async fn system_notes(store: &Arc<dyn SessionEventStore>, sid: &SessionKey) -> Vec<String> {
    store
        .load_all_events(sid)
        .await
        .unwrap()
        .into_iter()
        .filter_map(|r| match r.event {
            SessionEvent::SystemMessage { content, .. } => Some(content),
            _ => None,
        })
        .collect()
}

/// The user typed something, the engine wrote its task row, and the process
/// died before the seed reached the log. The message is gone; the only honest
/// thing is to say so, ONCE — the row is stamped, so a second boot writes
/// nothing more — and never to re-run anything (R7: no run is chosen for the
/// user here).
#[tokio::test]
async fn a_task_whose_seed_never_landed_gets_exactly_one_resend_notice_across_two_boots() {
    let (store, db, sid) = orphan_fixture("buy milk").await;
    db.reconcile_orphaned_tasks().await.unwrap();
    let adapter = Arc::new(RecordingAdapter::new());
    let calls = adapter.calls.clone();
    let registry = registry_with_agent(sid.agent_id()).await;
    let boot = || {
        Arc::new(
            ResumeCoordinator::new(
                store.clone(),
                ResumeConfig::default(),
                adapter.clone() as Arc<dyn ExecutionAdapter>,
                registry.clone(),
                sessions(),
                test_bus(),
            )
            .with_state_database(db.clone()),
        )
    };
    assert_eq!(boot().resume_interrupted_runs().await.notified, 1);
    assert_eq!(
        boot().resume_interrupted_runs().await.notified,
        0,
        "idempotent across boots"
    );
    let notes = system_notes(&store, &sid).await;
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(
        notes[0].contains("lost before it was recorded")
            && notes[0].contains("buy milk")
            && notes[0].contains("re-send"),
        "{}",
        notes[0]
    );
    assert!(
        calls.lock().await.is_empty(),
        "a lost-input notice never re-triggers a run"
    );
}

/// The row's session has an open run: the seed DID land and the resume arm
/// owns the session. The notice arm must neither speak nor leave the row for
/// the next boot to re-ask — the question is closed, so the row is stamped.
#[tokio::test]
async fn a_task_whose_session_has_an_open_run_is_left_to_the_resume_arm() {
    let store = store();
    let sid = SessionKey::main("orphan-open-run");
    let db = Arc::new(StateDatabase::in_memory().unwrap());
    // Row first, then the seed — the engine's order.
    orphan_task_row(&db, &sid, "do a long task").await;
    seed_interrupted_run(&store, &sid).await;
    db.reconcile_orphaned_tasks().await.unwrap();
    let adapter = Arc::new(RecordingAdapter::new());
    let calls = adapter.calls.clone();
    let coordinator = Arc::new(
        ResumeCoordinator::new(
            store.clone(),
            ResumeConfig::default(),
            adapter as Arc<dyn ExecutionAdapter>,
            registry_with_agent(sid.agent_id()).await,
            sessions(),
            test_bus(),
        )
        .with_state_database(db.clone()),
    );
    let report = coordinator.resume_interrupted_runs().await;
    assert_eq!((report.resumed, report.notified), (1, 0), "{report:?}");
    assert_eq!(
        calls.lock().await.len(),
        1,
        "the resume arm re-triggered it"
    );
    assert!(
        system_notes(&store, &sid).await.is_empty(),
        "no notice for a session the resume arm owns"
    );
    assert!(
        db.unadjudicated_interrupted_tasks(0)
            .await
            .unwrap()
            .is_empty(),
        "the row IS stamped: closed by the resume arm, not left for the next boot"
    );
}

#[tokio::test]
async fn an_age_hold_writes_neither_a_closer_nor_an_abandonment_note() {
    let store = store();
    let sid = SessionKey::main("orphan-abandoned");
    // A few seconds old: with `max_age_secs: 0` the age is strictly positive
    // whatever millisecond the scan runs in.
    let old_at = now_ms() - 5_000;
    store
        .append(
            &sid,
            1,
            &SessionEvent::RunStarted {
                workspace_evidence: None,
                run_id: "r-old".into(),
                at: old_at,
                project_root: None,
                envelope: Some(served()),
                telecom_provenance: PersistedTelecomMarker::Ordinary,
            },
            old_at,
        )
        .await
        .unwrap();
    let adapter = Arc::new(RecordingAdapter::new());
    let calls = adapter.calls.clone();
    let coordinator = Arc::new(ResumeCoordinator::new(
        store.clone(),
        ResumeConfig {
            max_age_secs: 0,
            ..ResumeConfig::default()
        },
        adapter as Arc<dyn ExecutionAdapter>,
        registry_with_agent(sid.agent_id()).await,
        sessions(),
        test_bus(),
    ));
    let report = coordinator.resume_interrupted_runs().await;
    assert_eq!((report.resumed, report.abandoned), (0, 0));
    assert_eq!(report.refused[0].1.reason(), "too_old");
    assert!(calls.lock().await.is_empty());
    assert_eq!(store.load_all_events(&sid).await.unwrap().len(), 1);
}

/// A resume re-trigger writes a task row with `task_prompt = ""` (`retrigger`
/// sends `input: String::new()`), and the crash-loop ratchet leaves such a row
/// with no events of its own every boot. There is no message to re-send, so
/// the row is adjudicated silently — stamped, never announced.
#[tokio::test]
async fn a_resume_retrigger_row_with_an_empty_prompt_is_adjudicated_without_a_notice() {
    // empty prompt = the retrigger's shape
    let (store, db, sid) = orphan_fixture("").await;
    db.reconcile_orphaned_tasks().await.unwrap();
    let boot = Arc::new(
        ResumeCoordinator::new(
            store.clone(),
            ResumeConfig::default(),
            Arc::new(RecordingAdapter::new()) as Arc<dyn ExecutionAdapter>,
            registry_with_agent(sid.agent_id()).await,
            sessions(),
            test_bus(),
        )
        .with_state_database(db.clone()),
    );
    assert_eq!(boot.resume_interrupted_runs().await.notified, 0);
    assert!(
        system_notes(&store, &sid).await.is_empty(),
        "an empty prompt is never a lost message"
    );
    assert!(
        db.unadjudicated_interrupted_tasks(0)
            .await
            .unwrap()
            .is_empty(),
        "stamped, so it is not re-examined every boot"
    );
}

/// The seed landed and its run closed before the process died: the shape
/// every row on an upgraded database has on its first boot, and the one a
/// crash between `RunFinished` and the row's status update leaves behind.
/// Nothing was lost, so a notice here would tell the user to re-send a
/// message that was answered. Mutation partner: `let seeded = false;` turns
/// this red (the lost-seed test cannot — it has no `UserMessage` to detect).
#[tokio::test]
async fn a_task_whose_seed_landed_and_whose_run_closed_is_stamped_without_a_notice() {
    let store = store();
    let sid = SessionKey::main("orphan-landed");
    let db = Arc::new(StateDatabase::in_memory().unwrap());
    // Row first, then the seed and its whole run — the engine's order.
    orphan_task_row(&db, &sid, "buy milk").await;
    let tid = TurnId::new_v4();
    let at = now_ms();
    let events = [
        seeded_user(tid, "buy milk", at),
        SessionEvent::RunStarted {
            workspace_evidence: None,
            run_id: "r-landed".into(),
            at: at + 1,
            project_root: None,
            envelope: None,
            telecom_provenance: PersistedTelecomMarker::Ordinary,
        },
        SessionEvent::RunFinished {
            run_id: "r-landed".into(),
            outcome: RunOutcome::Completed,
            at: at + 2,
        },
    ];
    for (i, ev) in events.into_iter().enumerate() {
        store
            .append(&sid, (i as u64) + 1, &ev, at + i as i64)
            .await
            .unwrap();
    }
    db.reconcile_orphaned_tasks().await.unwrap();
    let coordinator = Arc::new(
        ResumeCoordinator::new(
            store.clone(),
            ResumeConfig::default(),
            Arc::new(RecordingAdapter::new()) as Arc<dyn ExecutionAdapter>,
            registry_with_agent(sid.agent_id()).await,
            sessions(),
            test_bus(),
        )
        .with_state_database(db.clone()),
    );
    let report = coordinator.resume_interrupted_runs().await;
    assert_eq!(
        (report.resumed, report.abandoned, report.notified),
        (0, 0, 0),
        "{report:?}"
    );
    assert!(
        system_notes(&store, &sid).await.is_empty(),
        "the seed landed: there is nothing to re-send"
    );
    assert!(
        db.unadjudicated_interrupted_tasks(0)
            .await
            .unwrap()
            .is_empty(),
        "stamped: the question is closed"
    );
}

/// `[resume] enabled = false` turns off run resumption, not the lost-input
/// notice: a message that never reached the log is not a run to resume. A
/// disabled launch visits no candidate and walks no marker log, and its
/// `settle` still adjudicates the task rows — the boot wiring settles it
/// for exactly this reason.
#[tokio::test]
async fn a_disabled_resume_scan_still_writes_the_lost_input_notice() {
    let (store, db, sid) = orphan_fixture("buy milk").await;
    db.reconcile_orphaned_tasks().await.unwrap();
    let adapter = Arc::new(RecordingAdapter::new());
    let calls = adapter.calls.clone();
    let boot = Arc::new(
        ResumeCoordinator::new(
            store.clone(),
            ResumeConfig {
                enabled: false,
                ..ResumeConfig::default()
            },
            adapter as Arc<dyn ExecutionAdapter>,
            registry_with_agent(sid.agent_id()).await,
            sessions(),
            test_bus(),
        )
        .with_state_database(db.clone()),
    );
    let report = boot.resume_interrupted_runs().await;
    assert_eq!(
        (report.scanned, report.notified),
        (0, 1),
        "nothing scanned, one notice: {report:?}"
    );
    assert!(
        calls.lock().await.is_empty(),
        "disabled: nothing re-triggered"
    );
    let notes = system_notes(&store, &sid).await;
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(notes[0].contains("buy milk"), "{}", notes[0]);
    assert!(
        db.unadjudicated_interrupted_tasks(0)
            .await
            .unwrap()
            .is_empty(),
        "stamped even with the scan off"
    );
}

/// A row whose `parent_session_id` is spelled the LEGACY way still gets its
/// notice. The coordinator reads a key string somebody else PERSISTED, so it
/// must accept every spelling the store ever wrote — `from_key_string`
/// (= `parse().or_else(from_legacy)`), never `parse` alone. Derived from the
/// parser pair rather than from a hand-written key: the fixture asserts the
/// string is legacy-only before relying on it. (The pin the deleted
/// `orphan_notice` module carried, moved to the arm that replaced it.)
#[tokio::test]
async fn a_legacy_spelled_session_key_still_gets_its_lost_input_notice() {
    let legacy = "agent:legacyorphan:peer:telegram:99";
    assert!(
        SessionKey::parse(legacy).is_none() && SessionKey::from_key_string(legacy).is_some(),
        "fixture no longer exercises the legacy-only branch"
    );
    let key = SessionKey::from_key_string(legacy).unwrap();
    let store = store();
    let db = Arc::new(StateDatabase::in_memory().unwrap());
    orphan_task_row_keyed(&db, legacy, key.agent_id(), "buy milk").await;
    db.reconcile_orphaned_tasks().await.unwrap();
    let boot = Arc::new(
        ResumeCoordinator::new(
            store.clone(),
            ResumeConfig::default(),
            Arc::new(RecordingAdapter::new()) as Arc<dyn ExecutionAdapter>,
            registry_with_agent(key.agent_id()).await,
            sessions(),
            test_bus(),
        )
        .with_state_database(db.clone()),
    );
    assert_eq!(
        boot.resume_interrupted_runs().await.notified,
        1,
        "a legacy-spelled key got no lost-input notice at all"
    );
    let notes = system_notes(&store, &key).await;
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(notes[0].contains("buy milk"), "{}", notes[0]);
}

// ---------------------------------------------------------------------------
// Telecom provenance gate (C2 / I2): refusal happens BEFORE any write.
// ---------------------------------------------------------------------------

fn marker_json(v: serde_json::Value) -> PersistedTelecomMarker {
    serde_json::from_value(v).expect("marker deserialises into a variant")
}

fn public_marker_json() -> PersistedTelecomMarker {
    // Digest of the admitted +15550000001 sample used by sample_public_context.
    // That crate-private test helper is unavailable to integration tests.
    const CALLER_DIGEST: &str = "b901a8dbc358781e7d4bed9877ad8ffabe917cdd0cf6131cb048c6bdfd99572e";
    marker_json(serde_json::json!({
        "version": MARKER_VERSION, "state": "public", "channel": "sms",
        "region": "r", "binding_ref": "b", "connection_generation": 7,
        "caller_digest": CALLER_DIGEST,
    }))
}

/// Every marker the gate must refuse, with the reason word it must refuse under.
fn refused_markers() -> Vec<(&'static str, PersistedTelecomMarker, &'static str)> {
    vec![
        (
            "legacy",
            PersistedTelecomMarker::Legacy,
            "telecom_provenance_legacy",
        ),
        (
            "unknown",
            marker_json(serde_json::json!({"version": 2, "state": "public"})),
            "telecom_provenance_unreadable",
        ),
        (
            "corrupt",
            marker_json(serde_json::json!({"version": 1})),
            "telecom_provenance_unreadable",
        ),
    ]
}

async fn coordinator_with(
    store: &Arc<dyn SessionEventStore>,
    sid: &SessionKey,
) -> (
    Arc<ResumeCoordinator>,
    Arc<Mutex<Vec<Call>>>,
    Arc<Mutex<Vec<Option<TelecomPublicContext>>>>,
) {
    let adapter = Arc::new(RecordingAdapter::new());
    let calls = adapter.calls.clone();
    let telecom = adapter.telecom.clone();
    let c = Arc::new(ResumeCoordinator::new(
        store.clone(),
        ResumeConfig::default(),
        adapter as Arc<dyn ExecutionAdapter>,
        registry_with_agent(sid.agent_id()).await,
        sessions(),
        test_bus(),
    ));
    (c, calls, telecom)
}

/// Boot: an interrupted run whose marker cannot prove it ordinary or public is
/// refused with nothing written — no ToolError repair, no intent stamp, no
/// closer — and nothing dispatched.
#[tokio::test]
async fn boot_refuses_unproven_provenance_before_any_write() {
    for (name, marker, word) in refused_markers() {
        let store = store();
        let sid = SessionKey::main(format!("prov-boot-{name}"));
        seed_interrupted_run_with(&store, &sid, None, marker).await;
        let before = store.load_all_events(&sid).await.unwrap().len();
        let (c, calls, telecom) = coordinator_with(&store, &sid).await;
        let r = c.resume_interrupted_runs().await;
        assert_eq!(
            (r.scanned, r.resumed, r.abandoned),
            (1, 0, 0),
            "{name}: {r:?}"
        );
        assert_eq!(r.refused.len(), 1, "{name}: {:?}", r.refused);
        assert_eq!(r.refused[0].0, sid);
        assert_eq!(r.refused[0].1.reason(), word, "{name}");
        assert!(calls.lock().await.is_empty(), "{name}: nothing dispatched");
        assert!(telecom.lock().await.is_empty());
        let all = store.load_all_events(&sid).await.unwrap();
        assert_eq!(all.len(), before, "{name}: log untouched: {all:?}");
        assert!(stamps(&store, &sid).await.is_empty(), "{name}: no stamp");
        assert!(
            !all.iter().any(|r| matches!(
                r.event,
                SessionEvent::ToolError { .. } | SessionEvent::RunFinished { .. }
            )),
            "{name}: no repair / closer"
        );
    }
}

/// Manual (`resume_session`) path: the same refusal, the same silence.
#[tokio::test]
async fn manual_resume_refuses_unproven_provenance_before_any_write() {
    for (name, marker, word) in refused_markers() {
        let store = store();
        let sid = SessionKey::main(format!("prov-manual-{name}"));
        seed_interrupted_run_with(&store, &sid, None, marker).await;
        let before = store.load_all_events(&sid).await.unwrap().len();
        let (c, calls, _telecom) = coordinator_with(&store, &sid).await;
        let r = c.resume_session(&sid).await.expect("resume_session");
        assert_eq!((r.resumed, r.abandoned), (0, 0), "{name}: {r:?}");
        assert_eq!(r.refused.len(), 1, "{name}: {:?}", r.refused);
        assert_eq!(r.refused[0].1.reason(), word, "{name}");
        assert!(calls.lock().await.is_empty(), "{name}: nothing dispatched");
        assert_eq!(
            store.load_all_events(&sid).await.unwrap().len(),
            before,
            "{name}: log untouched"
        );
        assert!(stamps(&store, &sid).await.is_empty(), "{name}: no stamp");
    }
}

/// Ordering witness: a legacy run that already spent its whole attempt budget
/// is REFUSED under the provenance word, not abandoned by the attempt gate —
/// the gate runs before the counters, so nothing is written to it either.
#[tokio::test]
async fn provenance_refusal_precedes_the_attempt_gate() {
    let store = store();
    let sid = SessionKey::main("prov-cap");
    seed_interrupted_run_with(&store, &sid, None, PersistedTelecomMarker::Legacy).await;
    // RunStarted sits at seq 3 in this seed; three stamps == default cap.
    let head = store.load_head_seq(&sid).await.unwrap();
    let at = now_ms();
    for attempt in 1..=3u32 {
        store
            .append(
                &sid,
                head + u64::from(attempt),
                &SessionEvent::ResumeAttempted { target: 3, attempt },
                at + i64::from(attempt),
            )
            .await
            .unwrap();
    }
    let before = store.load_all_events(&sid).await.unwrap().len();
    let (c, calls, _t) = coordinator_with(&store, &sid).await;
    let r = c.resume_interrupted_runs().await;
    assert_eq!((r.resumed, r.abandoned), (0, 0), "{r:?}");
    assert_eq!(r.refused.len(), 1, "{:?}", r.refused);
    assert_eq!(r.refused[0].1.reason(), "telecom_provenance_legacy");
    assert!(calls.lock().await.is_empty());
    assert_eq!(store.load_all_events(&sid).await.unwrap().len(), before);
}

/// Consumer end: a journaled Public marker is restored into the very
/// `RunRequest` the adapter receives; an Ordinary marker restores to `None`.
#[tokio::test]
async fn telecom_public_recovery_limit_is_not_an_ordinary_user_limit() {
    // Both the spend policy and the ledger are process-wide.
    if std::env::var_os("ALEPH_TEST_PUBLIC_RECOVERY_LIMIT").is_none() {
        assert!(std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "telecom_public_recovery_limit_is_not_an_ordinary_user_limit",
                "--nocapture"
            ])
            .env("ALEPH_TEST_PUBLIC_RECOVERY_LIMIT", "1")
            .status()
            .unwrap()
            .success());
        return;
    }
    use alephcore::spend;
    spend::install_ledger(Arc::new(spend::InMemorySpendLedger::default()));
    let mut policy = spend::current_policy();
    policy.telecom_public_usd = Some(0.0);
    spend::install_policy(policy);
    let public = store();
    let sid = SessionKey::main("limit-public");
    seed_interrupted_run_with(&public, &sid, Some(served()), public_marker_json()).await;
    let before = public.load_all_events(&sid).await.unwrap().len();
    let (c, calls, _) = coordinator_with(&public, &sid).await;
    for report in [
        c.resume_session(&sid).await.unwrap(),
        c.resume_interrupted_runs().await,
    ] {
        assert_eq!(report.resumed, 0, "{report:?}");
        assert_eq!(report.refused[0].1.reason(), "budget_exhausted");
    }
    assert!(calls.lock().await.is_empty());
    assert_eq!(public.load_all_events(&sid).await.unwrap().len(), before);
    let ordinary = store();
    let sid = SessionKey::main("limit-ordinary");
    seed_interrupted_run_with(
        &ordinary,
        &sid,
        Some(served()),
        PersistedTelecomMarker::Ordinary,
    )
    .await;
    let (c, calls, _) = coordinator_with(&ordinary, &sid).await;
    assert_eq!(c.resume_interrupted_runs().await.resumed, 1);
    assert_eq!(calls.lock().await.len(), 1);
}

#[tokio::test]
async fn resume_restores_public_into_the_dispatched_request() {
    let store1 = store();
    let sid = SessionKey::main("prov-public");
    seed_interrupted_run_with(&store1, &sid, Some(served()), public_marker_json()).await;
    let (c, calls, telecom) = coordinator_with(&store1, &sid).await;
    let r = c.resume_interrupted_runs().await;
    assert_eq!((r.resumed, r.abandoned), (1, 0), "{r:?}");
    assert!(r.refused.is_empty(), "{:?}", r.refused);
    assert_eq!(calls.lock().await.len(), 1);
    let seen = telecom.lock().await;
    assert_eq!(seen.len(), 1);
    let ctx = seen[0].as_ref().expect("public context restored");
    assert_eq!(ctx.provenance().region(), "r");
    assert_eq!(ctx.provenance().binding_ref(), "b");
    assert_eq!(ctx.provenance().connection_generation(), 7);
    drop(seen);

    let store2 = store();
    let sid = SessionKey::main("prov-ordinary");
    seed_interrupted_run_with(
        &store2,
        &sid,
        Some(served()),
        PersistedTelecomMarker::Ordinary,
    )
    .await;
    let (c, _calls, telecom) = coordinator_with(&store2, &sid).await;
    let r = c.resume_interrupted_runs().await;
    assert_eq!(r.resumed, 1, "{r:?}");
    assert_eq!(telecom.lock().await.as_slice(), &[None]);
}

#[tokio::test]
async fn workspace_evidence_refuses_ambiguous_turn_once_across_two_boots() {
    for (root, evidence) in [
        (Some("legacy-\u{fffd}"), None),
        (None, Some(serde_json::json!({"kind": "unverified"}))),
        (None, Some(serde_json::json!({"kind": "future"}))),
    ] {
        let store = store();
        let sid = SessionKey::main("workspace-evidence");
        seed_interrupted_run(&store, &sid).await;
        let records = store.load_all_events(&sid).await.unwrap();
        // Use the event store's normal append contract for a marker with a dangling call.
        let fresh = self::store();
        let mut batch = vec![];
        for record in records {
            let mut wire = serde_json::to_value(&record.event).unwrap();
            if matches!(&record.event, SessionEvent::RunStarted { .. }) {
                wire["project_root"] = serde_json::json!(root);
                if let Some(evidence) = &evidence {
                    wire["workspace_evidence"] = evidence.clone();
                }
            }
            let event = serde_json::from_value(wire).unwrap();
            batch.push((event, record.created_at_ms));
        }
        fresh
            .append_batch(&sid, 1, &batch, None, Durability::Barrier)
            .await
            .unwrap();
        let adapter = Arc::new(RecordingAdapter::new());
        let calls = adapter.calls.clone();
        let registry = registry_with_agent(sid.agent_id()).await;
        let coordinator = Arc::new(ResumeCoordinator::new(
            fresh.clone(),
            ResumeConfig::default(),
            adapter,
            registry,
            sessions(),
            test_bus(),
        ));
        let first = coordinator.resume_interrupted_runs().await;
        let second = coordinator.resume_interrupted_runs().await;
        assert_eq!(second.abandoned, 0);
        assert_eq!(second.resumed, 0);
        assert_eq!(first.refused[0].1.reason(), "workspace_unverified");
        assert_eq!(first.abandoned, 1, "{root:?} {evidence:?}");
        assert_eq!(first.resumed, 0);
        assert!(calls.lock().await.is_empty());
        let records = fresh.load_all_events(&sid).await.unwrap();
        assert_eq!(
            records
                .iter()
                .filter(|r| matches!(&r.event, SessionEvent::ToolError { .. }))
                .count(),
            1
        );
        assert_eq!(
            records
                .iter()
                .filter(|r| matches!(
                    &r.event,
                    SessionEvent::RunFinished {
                        outcome: RunOutcome::Abandoned,
                        ..
                    }
                ))
                .count(),
            1
        );
        assert!(records.iter().any(|r| matches!(&r.event, SessionEvent::SystemMessage { content, .. } if content.contains("workspace"))));
    }
}

#[tokio::test]
async fn workspace_evidence_valid_roots_preserve_directory_and_authorization() {
    let dir = tempfile::tempdir().unwrap();
    let ordinary = dir.path().join("ordinary");
    let literal = dir.path().join("literal-\u{fffd}");
    std::fs::create_dir(&ordinary).unwrap();
    std::fs::create_dir(&literal).unwrap();
    for (root, evidence) in [
        (Some(ordinary.as_path()), None),
        (None, Some(serde_json::json!({"kind": "no_workspace"}))),
        (
            Some(literal.as_path()),
            Some(serde_json::json!({"kind": "verified", "path": literal.to_str().unwrap()})),
        ),
    ] {
        let original = store();
        let sid = SessionKey::main("workspace-valid");
        seed_interrupted_run(&original, &sid).await;
        let fresh = store();
        let mut batch = vec![];
        for record in original.load_all_events(&sid).await.unwrap() {
            let mut wire = serde_json::to_value(&record.event).unwrap();
            if matches!(&record.event, SessionEvent::RunStarted { .. }) {
                wire["project_root"] = serde_json::json!(root.and_then(std::path::Path::to_str));
                if let Some(evidence) = &evidence {
                    wire["workspace_evidence"] = evidence.clone();
                }
            }
            batch.push((serde_json::from_value(wire).unwrap(), record.created_at_ms));
        }
        fresh
            .append_batch(&sid, 1, &batch, None, Durability::Barrier)
            .await
            .unwrap();
        let sessions = sessions();
        alephcore::scope::with_scope(
            Some(alephcore::scope::ScopeAttribution {
                owner_user_id: "u-alice".into(),
                scope: alephcore::scope::ScopeId::Project("workspace-room".into()),
            }),
            sessions.get_or_create(&sid),
        )
        .await
        .unwrap();
        let adapter = Arc::new(RecordingAdapter::new());
        let calls = adapter.calls.clone();
        let coordinator = Arc::new(ResumeCoordinator::new(
            fresh,
            ResumeConfig::default(),
            adapter,
            registry_with_agent(sid.agent_id()).await,
            sessions,
            test_bus(),
        ));
        let report = coordinator.resume_interrupted_runs().await;
        assert_eq!(report.resumed, 1, "{report:?}");
        let calls = calls.lock().await;
        let metadata = &calls[0].1;
        assert_eq!(
            metadata.get("project_root").map(String::as_str),
            root.and_then(std::path::Path::to_str)
        );
        let scope = alephcore::scope::scope_from_metadata(metadata).unwrap();
        assert_eq!(scope.owner_user_id, "u-alice");
        assert_eq!(
            scope.scope,
            alephcore::scope::ScopeId::Project("workspace-room".into())
        );
    }
}

fn served() -> alephcore::session::events::RunEnvelopeSnapshot {
    alephcore::session::events::RunEnvelopeSnapshot {
        model_provider: Some("openai".into()),
        model: Some("aleph-test-model".into()),
        ..Default::default()
    }
}

#[tokio::test]
async fn recovery_policy_missing_or_retired_binding_never_dispatches() {
    for envelope in [
        None,
        Some(Default::default()),
        Some(alephcore::session::events::RunEnvelopeSnapshot {
            model: Some("no-longer-configured".into()),
            ..served()
        }),
        Some(alephcore::session::events::RunEnvelopeSnapshot {
            model_provider: None,
            ..served()
        }),
        Some(alephcore::session::events::RunEnvelopeSnapshot {
            model_provider: Some("deepseek".into()),
            model: Some("deepseek-chat".into()),
            ..served()
        }),
    ] {
        let store = store();
        let sid = SessionKey::main("model-required");
        seed_interrupted_run_with_envelope(&store, &sid, envelope).await;
        let adapter = Arc::new(RecordingAdapter::new());
        let coordinator = Arc::new(ResumeCoordinator::new(
            store.clone(),
            ResumeConfig::default(),
            adapter.clone(),
            registry_with_agent(sid.agent_id()).await,
            sessions(),
            test_bus(),
        ));
        for report in [
            coordinator.resume_interrupted_runs().await,
            coordinator.resume_session(&sid).await.unwrap(),
        ] {
            assert_eq!(report.resumed, 0, "{report:?}");
            assert_eq!(report.refused[0].1.reason(), "model_unavailable");
        }
        assert!(adapter.calls.lock().await.is_empty());
        assert_eq!(store.load_all_events(&sid).await.unwrap().len(), 5);
    }
}

#[tokio::test]
async fn recovery_policy_manual_continue_keeps_link_and_pin_after_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let open = || -> Arc<dyn SessionEventStore> {
        let db = rusqlite::Connection::open(dir.path().join("events.sqlite")).unwrap();
        migrate_add_session_events(&db).unwrap();
        Arc::new(SqliteEventStore::new(db))
    };
    let sid = SessionKey::main("manual-pin");
    seed_interrupted_run_with_envelope(&open(), &sid, Some(served())).await;
    let store = open();
    let adapter = Arc::new(RecordingAdapter::new());
    let config: ResumeConfig =
        toml::from_str("max_age_secs=0\nmax_attempts=0\n[by_kind]\nchat='A'").unwrap();
    let coordinator = Arc::new(ResumeCoordinator::new(
        store.clone(),
        config,
        adapter.clone(),
        registry_with_agent(sid.agent_id()).await,
        sessions(),
        test_bus(),
    ));
    let auto = coordinator.resume_interrupted_runs().await;
    assert_eq!((auto.resumed, auto.abandoned), (0, 0));
    assert_eq!(store.load_all_events(&sid).await.unwrap().len(), 5);
    let manual = coordinator.resume_session(&sid).await.unwrap();
    assert_eq!(manual.resumed, 1, "{manual:?}");
    assert_eq!(
        adapter.calls.lock().await[0].2,
        Some(
            alephcore::gateway::model_override::ModelOverride::Qualified {
                provider: "openai".into(),
                model: "aleph-test-model".into()
            }
        )
    );
    assert!(store
        .load_all_events(&sid)
        .await
        .unwrap()
        .iter()
        .any(|row| matches!(
            row.event,
            SessionEvent::ResumeAttempted {
                target: 3,
                attempt: 1
            }
        )));
}

#[tokio::test]
async fn recovery_policy_reopens_last_bound_route_for_this_run_only() {
    let dir = tempfile::tempdir().unwrap();
    let open = || -> Arc<dyn SessionEventStore> {
        let db = rusqlite::Connection::open(dir.path().join("events.sqlite")).unwrap();
        migrate_add_session_events(&db).unwrap();
        Arc::new(SqliteEventStore::new(db))
    };
    use alephcore::agents::thinking::{
        ThinkLevel, THINK_LEVEL_SESSION_KEY, THINK_LEVEL_VERSION_KEY,
    };
    let sid = SessionKey::main("changed-route");
    let store = open();
    let mut envelope = served();
    envelope.think_level = Some(ThinkLevel::Max.id().into());
    seed_interrupted_run_with_envelope(&store, &sid, Some(envelope)).await;
    for (target, run, model) in [
        (3, "run-1", "active"),
        (3, "stale-run", "unrelated"),
        (1, "run-1", "wrong-anchor"),
    ] {
        let seq = store.load_head_seq(&sid).await.unwrap() + 1;
        let event = SessionEvent::RunModelBound {
            target,
            run_id: run.into(),
            provider: "backup".into(),
            model: Some(model.into()),
        };
        store.append(&sid, seq, &event, now_ms()).await.unwrap();
    }
    drop(store);
    let adapter = Arc::new(RecordingAdapter::new());
    let coordinator = Arc::new(ResumeCoordinator::new(
        open(),
        ResumeConfig::default(),
        adapter.clone(),
        registry_with_agent(sid.agent_id()).await,
        sessions(),
        test_bus(),
    ));
    let report = coordinator.resume_session(&sid).await.unwrap();
    assert_eq!(report.resumed, 1, "{report:?}");
    let calls = adapter.calls.lock().await;
    assert_eq!(
        calls[0].1.get(THINK_LEVEL_VERSION_KEY).map(String::as_str),
        Some("2")
    );
    assert_eq!(
        calls[0].1.get(THINK_LEVEL_SESSION_KEY).map(String::as_str),
        Some(ThinkLevel::Max.id())
    );
    assert_eq!(
        calls[0].2,
        Some(
            alephcore::gateway::model_override::ModelOverride::Qualified {
                provider: "backup".into(),
                model: "active".into()
            }
        )
    );
}

#[tokio::test]
async fn legacy_and_uncertain_settlements_never_reach_the_model() {
    use alephcore::session::{
        ToolExecutionAttempt, ToolExecutionInputEvidence, ToolExecutionSettlement as Settlement,
    };
    for outcome in [
        None,
        Some(Settlement::Cancelled),
        Some(Settlement::Failed),
        Some(Settlement::OutcomeUnknown),
    ] {
        let events = store();
        let sid = SessionKey::main("unknown-effect");
        seed_interrupted_run(&events, &sid).await;
        let records = events.load_all_events(&sid).await.unwrap();
        let SessionEvent::ToolExecutionTracked { key, .. } = &records.last().unwrap().event else {
            panic!("missing tracked pair")
        };
        let events = if let Some(settlement) = outcome {
            let at = now_ms();
            let attempt_id = uuid::Uuid::new_v4();
            let attempt = ToolExecutionAttempt {
                attempt_id,
                target: alephcore::capability::descriptor::CapabilityId {
                    namespace: "aleph/tools".into(),
                    name: "bash_exec".into(),
                },
                input: ToolExecutionInputEvidence::Withheld,
                owner_generation: Some(1),
                replay: None,
            };
            for event in [
                SessionEvent::ToolExecutionAdmitted {
                    key: key.clone(),
                    attempt,
                    at,
                },
                SessionEvent::ToolExecutionSettled {
                    key: key.clone(),
                    attempt_id,
                    settlement,
                    at,
                },
            ] {
                events
                    .append_tool_execution(&sid, &event, at)
                    .await
                    .unwrap();
            }
            if settlement == Settlement::Failed {
                // Delivery of an error is not proof that the service did nothing.
                let error = SessionEvent::ToolError {
                    turn_id: key.turn_id,
                    call_id: key.call_id.clone(),
                    error: "connection lost".into(),
                    delivery_unavailable: false,
                    at,
                };
                let next = events.load_head_seq(&sid).await.unwrap() + 1;
                events.append(&sid, next, &error, at).await.unwrap();
            }
            events
        } else {
            let legacy = store();
            for record in &records[..records.len() - 1] {
                legacy
                    .append(&sid, record.seq, &record.event, record.created_at_ms)
                    .await
                    .unwrap();
            }
            legacy
        };
        let head = events.load_head_seq(&sid).await.unwrap();
        let (coordinator, calls, _) = coordinator_with(&events, &sid).await;
        for report in [
            coordinator.resume_interrupted_runs().await,
            coordinator.resume_session(&sid).await.unwrap(),
        ] {
            assert_eq!(report.resumed, 0, "{outcome:?}: {report:?}");
            assert_eq!((report.replayed, report.effects_confirmed), (0, 0));
            assert_eq!(report.refused[0].1.reason(), "unverified");
            assert!(report.refused[0].1.detail().contains("重复"));
            assert_eq!(events.load_head_seq(&sid).await.unwrap(), head);
            assert!(calls.lock().await.is_empty());
        }
    }
}

#[tokio::test]
async fn missing_signed_tool_reasoning_blocks_manual_and_boot_before_repair() {
    assert_missing_tool_reasoning_is_held("signed-model", Some("private".into())).await;
}

#[tokio::test]
async fn missing_adaptive_tool_block_blocks_manual_and_boot_before_repair() {
    assert_missing_tool_reasoning_is_held("claude-opus-4-7", None).await;
}

async fn assert_missing_tool_reasoning_is_held(model: &str, thinking: Option<String>) {
    let store = store();
    let sid = SessionKey::main("missing-signature");
    seed_interrupted_run_with_envelope(
        &store,
        &sid,
        Some(alephcore::session::events::RunEnvelopeSnapshot {
            model_provider: Some("signed".into()),
            model: Some(model.into()),
            ..Default::default()
        }),
    )
    .await;
    let at = now_ms();
    store
        .append(
            &sid,
            6,
            &SessionEvent::AssistantMessage {
                turn_id: TurnId::new_v4(),
                at,
                usage: None,
                model: Some(model.into()),
                model_provider: Some("signed".into()),
                model_generation: None,
                content: alephcore::session::events::MessageContent {
                    text: "visible".into(),
                    blocks: vec![
                        serde_json::json!({"type":"tool_use","id":"x","name":"lookup","input":{}}),
                    ],
                    thinking,
                    thinking_signature: None,
                },
            },
            at,
        )
        .await
        .unwrap();
    let adapter = Arc::new(RecordingAdapter::new());
    let coordinator = Arc::new(ResumeCoordinator::new(
        store.clone(),
        ResumeConfig::default(),
        adapter.clone(),
        registry_with_agent(sid.agent_id()).await,
        sessions(),
        test_bus(),
    ));
    let before = store.load_recovery_events(&sid).await.unwrap().cut;
    let manual = coordinator.resume_session(&sid).await.unwrap();
    let boot = coordinator.resume_interrupted_runs().await;
    assert_eq!(manual.resumed + boot.resumed, 0);
    for report in [manual, boot] {
        assert_eq!(report.refused[0].1.reason(), "protocol_unavailable");
    }
    assert!(adapter.calls.lock().await.is_empty());
    assert_eq!(store.load_recovery_events(&sid).await.unwrap().cut, before);
}

#[path = "work_continuity/cross_model.rs"]
mod cross_model;

#[tokio::test]
async fn boot_sonnet_to_opus_requires_prior_signature() {
    assert_cross_model_boot(
        cross_model::SONNET,
        ("signed", cross_model::OPUS),
        Some("protocol_unavailable"),
    )
    .await;
}

#[tokio::test]
async fn boot_sonnet_to_openai_drops_prior_reasoning() {
    assert_cross_model_boot(cross_model::SONNET, cross_model::OPENAI, None).await;
}

#[tokio::test]
async fn boot_sonnet_to_unpublished_refuses_dispatch() {
    assert_cross_model_boot(
        cross_model::SONNET,
        cross_model::UNPUBLISHED,
        Some("model_unavailable"),
    )
    .await;
}

#[tokio::test]
async fn boot_opus_to_sonnet_strips_prior_reasoning() {
    assert_cross_model_boot(cross_model::OPUS, ("signed", cross_model::SONNET), None).await;
}

async fn assert_cross_model_boot(source: &str, target: (&str, &str), refusal: Option<&str>) {
    let store = store();
    let sid = SessionKey::main("cross-model");
    cross_model::seed(
        store.as_ref(),
        &sid,
        "signed",
        source,
        target,
        Some("private reasoning"),
    )
    .await;
    let adapter = Arc::new(RecordingAdapter::new());
    let coordinator = Arc::new(ResumeCoordinator::new(
        store.clone(),
        ResumeConfig::default(),
        adapter.clone(),
        registry_with_agent(sid.agent_id()).await,
        sessions(),
        test_bus(),
    ));
    let before = store.load_recovery_events(&sid).await.unwrap().cut;
    let report = coordinator.resume_interrupted_runs().await;
    let calls = adapter.calls.lock().await;
    assert_eq!(calls.len(), usize::from(refusal.is_none()));
    if let Some(reason) = refusal {
        assert_eq!(report.refused[0].1.reason(), reason);
        assert_eq!(store.load_recovery_events(&sid).await.unwrap().cut, before);
    } else {
        assert_eq!(report.resumed, 1);
        let route = calls[0].2.as_ref().unwrap();
        assert_eq!(route.provider(), Some(target.0));
        assert_eq!(route.model(), target.1);
    }
}
