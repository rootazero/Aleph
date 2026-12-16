use super::stability::{fresh_session, minimal_deps, HangingProvider};
use crate::harness::agent::act::control_groups;
use crate::harness::{AgentHarness, HarnessCallback};
use crate::providers::adapter::NativeToolCall;
use crate::session::events::{
    now_ms, MessageContent, SessionEvent, ToolOutput, ToolResultSource, ToolSourceGap,
};
use crate::session::tool_execution::ToolExecutionSettlement;
use crate::session::{SessionId, SessionService};
use crate::tools::result_store::ToolResultStore;
use crate::tools::runtime::{LoopTool, LoopToolRegistry, ToolResult};
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;

const COMPACT: &str = "session_compact";

#[test]
fn view_continue_same_run_control_groups() {
    assert!(control_groups(&[]).is_empty());
    assert_eq!(
        control_groups(&["first", COMPACT, "last"]),
        [0..1, 1..2, 2..3]
    );
    assert_eq!(
        control_groups(&[COMPACT, COMPACT, "a", "b", COMPACT]),
        [0..1, 1..2, 2..4, 4..5]
    );
}

struct ReceiptCallback(Option<CancellationToken>);
impl HarnessCallback for ReceiptCallback {
    fn on_tool_call_done(&mut self, id: &str, _: Option<&ToolOutput>, _: Option<&str>, _: u64) {
        if id == "1" {
            if let Some(cancel) = &self.0 {
                cancel.cancel();
            }
        }
    }
}

struct Effect {
    name: &'static str,
    executed: Arc<Mutex<Vec<&'static str>>>,
    steer: Option<(Arc<dyn SessionService>, SessionId)>,
}

#[async_trait::async_trait]
impl LoopTool for Effect {
    fn name(&self) -> &str {
        self.name
    }
    fn description(&self) -> &str {
        "Record execution"
    }
    fn schema(&self) -> serde_json::Value {
        serde_json::json!({"type":"object"})
    }
    fn is_concurrent_safe(&self, _: &serde_json::Value) -> bool {
        true
    }
    fn max_duration_ms(&self) -> Option<u64> {
        (self.name == "slow").then_some(50)
    }
    async fn execute(&self, _: serde_json::Value, _: CancellationToken) -> ToolResult {
        self.executed.lock().unwrap().push(self.name);
        if self.name == "slow" {
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        }
        if let Some((session, id)) = &self.steer {
            session
                .emit_event(
                    id,
                    SessionEvent::UserMessage {
                        turn_id: uuid::Uuid::new_v4(),
                        content: MessageContent {
                            text: "correction".into(),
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
        }
        ToolResult::Success {
            output: serde_json::json!(self.name),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Scenario {
    Normal,
    Cancel,
    Steer,
    ArchiveFailure,
}

async fn run_act(
    names: &[&'static str],
    parallel: Option<usize>,
    scenario: Scenario,
) -> (Vec<&'static str>, Vec<SessionEvent>) {
    let (session, id) = fresh_session("control").await;
    let executed = Arc::new(Mutex::new(Vec::new()));
    let mut registry = LoopToolRegistry::new();
    for name in names
        .iter()
        .copied()
        .collect::<std::collections::BTreeSet<_>>()
    {
        registry.register(Box::new(Effect {
            name,
            executed: executed.clone(),
            steer: (scenario == Scenario::Steer && name == COMPACT)
                .then(|| (session.clone(), id.clone())),
        }));
    }
    let tools = Arc::new(crate::tools::ScopedToolService::new(
        Arc::new(registry),
        Default::default(),
    ));
    let mut deps = minimal_deps(session.clone(), tools, Arc::new(HangingProvider));
    deps.parallel_tool_concurrency = parallel;
    let tmp = tempfile::tempdir().unwrap();
    if scenario == Scenario::ArchiveFailure {
        let base = tmp.path().join("results");
        std::fs::create_dir(&base).unwrap();
        std::fs::write(base.with_extension("tool_sources"), "blocked").unwrap();
        deps.result_store = Some(ToolResultStore::for_session(
            &Arc::new(ToolResultStore::with_dir_for_tests(base)),
            id.to_key_string(),
        ));
    }
    let harness = AgentHarness::new(deps);
    harness
        .last_prompt_seq
        .store(2, std::sync::atomic::Ordering::Relaxed);
    let turn = uuid::Uuid::new_v4();
    let cancel = CancellationToken::new();
    let mut callback = ReceiptCallback((scenario == Scenario::Cancel).then(|| cancel.clone()));
    let calls: Vec<_> = names
        .iter()
        .enumerate()
        .map(|(i, name)| NativeToolCall {
            id: i.to_string(),
            name: (*name).into(),
            arguments: serde_json::json!({}),
            thought_signature: None,
        })
        .collect();
    let ids: Vec<_> = calls.iter().map(|call| call.id.clone()).collect();
    harness
        .act(&id, turn, calls, &mut callback, 0, &cancel)
        .await
        .unwrap();
    assert_eq!(session.repair_tool_calls(&id, turn, &ids).await.unwrap(), 0);
    let events = session
        .get_events(&id, None, None)
        .await
        .unwrap()
        .into_iter()
        .map(|r| r.event)
        .collect();
    let executed = executed.lock().unwrap().clone();
    (executed, events)
}

#[tokio::test]
async fn view_continue_same_run_orders_journal_and_receipts() {
    for parallel in [None, Some(4)] {
        let (executed, events) =
            run_act(&["first", COMPACT, "last"], parallel, Scenario::Normal).await;
        assert_eq!(executed, ["first", COMPACT, "last"]);
        let order: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                SessionEvent::ToolCallRequested { call_id, .. } => {
                    Some(("request", call_id.as_str()))
                }
                SessionEvent::ToolExecutionSettled { key, .. } => {
                    Some(("settled", key.call_id.as_str()))
                }
                SessionEvent::ToolResult { call_id, .. } => Some(("receipt", call_id.as_str())),
                _ => None,
            })
            .collect();
        assert_eq!(
            order,
            ["0", "1", "2"]
                .map(|id| [("request", id), ("settled", id), ("receipt", id)])
                .concat()
        );
    }
}

#[tokio::test]
async fn view_continue_same_run_parallel_groups_finish_before_next_admission() {
    let (_, events) = run_act(
        &["first", "second", COMPACT, "third", "last"],
        Some(4),
        Scenario::Normal,
    )
    .await;
    // Parallel admission records both requests before either receipt. Completion
    // order within each pair is deliberately unconstrained.
    let order: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            SessionEvent::ToolCallRequested { call_id, .. } => Some(call_id.as_str()),
            SessionEvent::ToolResult { .. } => Some("done"),
            _ => None,
        })
        .collect();
    assert_eq!(
        order,
        ["0", "1", "done", "done", "2", "done", "3", "4", "done", "done"]
    );
}

#[tokio::test]
async fn view_continue_same_run_interrupts_after_control() {
    for scenario in [Scenario::Cancel, Scenario::Steer] {
        let (executed, events) = run_act(&["first", COMPACT, "last"], None, scenario).await;
        assert_eq!(executed, ["first", COMPACT]);
        assert!(events.iter().any(|event| match event {
            SessionEvent::ToolError { call_id, error, .. } =>
                scenario == Scenario::Cancel && call_id == "2" && error.contains("cancelled"),
            SessionEvent::ToolResult {
                call_id, output, ..
            } => scenario == Scenario::Steer && call_id == "2" && output.value["deferred"] == true,
            _ => false,
        }));
    }
}

#[tokio::test(start_paused = true)]
async fn view_continue_same_run_does_not_repeat_unknown_effect() {
    let (executed, events) = run_act(&["slow", COMPACT, "slow"], Some(4), Scenario::Normal).await;
    assert_eq!(executed, ["slow", COMPACT]);
    assert!(events.iter().any(|e| matches!(e, SessionEvent::ToolError { call_id, delivery_unavailable: true, .. } if call_id == "0")));
    assert!(events
        .iter()
        .any(|e| matches!(e, SessionEvent::ToolError { call_id, .. } if call_id == "2")));
}

#[tokio::test]
async fn view_continue_same_run_archive_failure_preserves_receipt_and_dedup() {
    let (executed, events) = run_act(
        &["first", COMPACT, "first"],
        Some(4),
        Scenario::ArchiveFailure,
    )
    .await;
    assert_eq!(executed, ["first", COMPACT]);
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, SessionEvent::ToolExecutionAdmitted { .. }))
            .count(),
        2
    );
    assert!(events.iter().any(|event| matches!(event,
        SessionEvent::ToolExecutionSettled { key, settlement: ToolExecutionSettlement::Succeeded, .. }
            if key.call_id == "0"
    )));
    for (id, gap) in [
        ("0", ToolSourceGap::Unavailable),
        ("2", ToolSourceGap::Duplicate),
    ] {
        let output = events
            .iter()
            .find_map(|event| match event {
                SessionEvent::ToolResult {
                    call_id, output, ..
                } if call_id == id => Some(output),
                _ => None,
            })
            .expect("missing durable receipt");
        assert_eq!(output.value, "first");
        assert_eq!(output.metadata.source, Some(ToolResultSource::Gap(gap)));
    }
}
