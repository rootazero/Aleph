use super::parse::parse_args;
use super::types::SubagentAction;
use super::*;
use crate::agents::background_tracker::CompletedOutcome;
use crate::agents::AgentRegistry;
use crate::providers::adapter::{ProviderResponse, RequestPayload};
use crate::providers::AiProvider;
use crate::session::in_process::InProcessActorSessionService;
use crate::session::store::{migrate_add_session_events, SessionEventStore, SqliteEventStore};
use crate::sync_primitives::AtomicU64;
use crate::tools::runtime::{LoopTool, ToolResult};
use crate::tools::service::{ToolDefinition, ToolError, ToolService};
use serde_json::json;
use std::future::Future;
use std::pin::Pin;

/// Noop tool service stub — never resolves any tool. Used by test helpers
/// that need a `parent_tools` dep but don't exercise tool execution.
struct NoopTestToolService;

#[async_trait::async_trait]
impl ToolService for NoopTestToolService {
    async fn execute(
        &self,
        _name: &str,
        _input: serde_json::Value,
    ) -> Result<crate::session::events::ToolOutput, ToolError> {
        Err(ToolError::NotFound {
            name: "test".into(),
        })
    }
    async fn list(&self) -> Vec<ToolDefinition> {
        vec![]
    }
    async fn describe(&self, _: &str) -> Option<ToolDefinition> {
        None
    }
    fn metadata_schema(&self) -> std::sync::Arc<[crate::tool_metadata::ToolDefinition]> {
        std::sync::Arc::from([])
    }
}

fn in_mem_session() -> Arc<dyn crate::session::service::SessionService> {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    migrate_add_session_events(&conn).unwrap();
    let store: Arc<dyn SessionEventStore> = Arc::new(SqliteEventStore::new(conn));
    Arc::new(InProcessActorSessionService::new(store))
}

/// Mock AI provider for unit tests.
struct MockAiProvider;

impl AiProvider for MockAiProvider {
    fn process<'a>(
        &'a self,
        _payload: RequestPayload<'a>,
    ) -> Pin<Box<dyn Future<Output = crate::error::Result<ProviderResponse>> + Send + 'a>> {
        Box::pin(async { Ok(ProviderResponse::text_only("mock response".to_string())) })
    }

    fn name(&self) -> &str {
        "mock"
    }

    fn color(&self) -> &str {
        "#000000"
    }
}

fn make_registry() -> Arc<AgentRegistry> {
    let registry = AgentRegistry::with_builtins();
    Arc::new(registry)
}

fn make_tracker() -> Arc<BackgroundAgentTracker> {
    Arc::new(BackgroundAgentTracker::new())
}

fn make_tool() -> SubagentTool {
    let provider: Arc<dyn AiProvider> = Arc::new(MockAiProvider);
    let chain = crate::harness::chain_context::ChainContext::new();
    SubagentTool::new(
        provider,
        chain,
        make_registry(),
        make_tracker(),
        in_mem_session(),
        Arc::new(NoopTestToolService),
    )
}

/// W11 — the tool's ADDRESSING verbs must be session-scoped, not just its
/// enumeration verbs. Before the chokepoint, a request_id belonging to another
/// session (learned from an announce echo, a log line, or a paste) could be
/// read via `check_status` and killed via `cancel`, and `wait`'s
/// `unknown_request_ids` annotation — the sentence the model is shown — omitted
/// it, so the tool actively told the model the id was fine.
#[tokio::test]
async fn foreign_request_id_is_unreachable_from_another_session() {
    let tracker = make_tracker();
    let provider: Arc<dyn AiProvider> = Arc::new(MockAiProvider);
    let chain = crate::harness::chain_context::ChainContext::new();
    let tool = SubagentTool::new(
        provider,
        chain,
        make_registry(),
        tracker.clone(),
        in_mem_session(),
        Arc::new(NoopTestToolService),
    )
    .with_parent_session_id("s-mine".to_string());

    // A background sub-agent owned by a DIFFERENT session, already finished.
    tracker.register_with_meta(
        "theirs".to_string(),
        CancellationToken::new(),
        "their task".to_string(),
        crate::agents::background_tracker::SpawnMeta {
            root_session: "s-other".to_string(),
            depth: 1,
            ..Default::default()
        },
    );
    tracker.mark_completed(
        "theirs",
        crate::agents::background_tracker::CompletedOutcome::ok_text("their secret output"),
    );

    // check_status must not hand over the other session's output.
    let status = tool
        .execute(
            json!({ "action": "check_status", "request_id": "theirs" }),
            CancellationToken::new(),
        )
        .await;
    match status {
        ToolResult::Error { error, .. } => assert!(
            error.contains("No background sub-agent found"),
            "an out-of-scope id must read exactly like an unknown one, got: {error}"
        ),
        ToolResult::Success { output } => {
            panic!("check_status leaked another session's result: {}", output)
        }
    }

    // cancel must not kill the other session's run.
    let cancelled = tool
        .execute(
            json!({ "action": "cancel", "request_id": "theirs" }),
            CancellationToken::new(),
        )
        .await;
    assert!(
        matches!(cancelled, ToolResult::Error { .. }),
        "cancel must refuse an out-of-scope request_id, got {cancelled:?}"
    );

    // ...and `wait` must NAME it as unknown rather than silently parking on it.
    let waited = tool
        .execute(
            json!({
                "action": "wait",
                "request_ids": ["theirs"],
                "timeout_secs": 1
            }),
            CancellationToken::new(),
        )
        .await;
    match waited {
        ToolResult::Error { error, .. } => assert!(
            error.contains("theirs"),
            "wait must name the unreachable id so the model can fix the call, got: {error}"
        ),
        other => panic!("wait must not resolve an out-of-scope id, got {other:?}"),
    }
}

#[test]
fn test_parse_args_basic() {
    let action = parse_args(&json!({ "task": "do something" })).unwrap();
    match action {
        SubagentAction::Run(args) => {
            assert_eq!(args.task, "do something");
            assert!(args.agent_type.is_none());
            assert!(args.model.is_none());
            assert_eq!(args.timeout_secs, 120);
            assert!(!args.run_in_background);
            assert!(args.context_summary.is_none());
        }
        _ => unreachable!("expected SubagentAction::Run"),
    }
}

#[test]
fn test_parse_args_full() {
    let action = parse_args(&json!({
        "task": "analyze code",
        "agent_type": "explore",
        "model": "fast",
        "timeout_secs": 60,
        "run_in_background": true,
        "context_summary": "We are working on a Rust project."
    }))
    .unwrap();

    match action {
        SubagentAction::Run(args) => {
            assert_eq!(args.task, "analyze code");
            assert_eq!(args.agent_type.as_deref(), Some("explore"));
            assert_eq!(args.model.as_deref(), Some("fast"));
            assert_eq!(args.timeout_secs, 60);
            assert!(args.run_in_background);
            assert_eq!(
                args.context_summary.as_deref(),
                Some("We are working on a Rust project.")
            );
        }
        _ => unreachable!("expected SubagentAction::Run"),
    }
}

#[test]
fn test_parse_args_empty_task() {
    let result = parse_args(&json!({ "task": "" }));
    assert!(result.is_err());
    assert!(result.unwrap_err().contains("must not be empty"));

    let result = parse_args(&json!({ "task": "   " }));
    assert!(result.is_err());

    let result = parse_args(&json!({}));
    assert!(result.is_err());
    assert!(result.unwrap_err().contains("missing required field"));
}

#[test]
fn test_parse_args_check_status() {
    let action = parse_args(&json!({ "request_id": "abc-123" })).unwrap();
    match action {
        SubagentAction::CheckStatus(rid) => assert_eq!(rid, "abc-123"),
        _ => unreachable!("expected SubagentAction::CheckStatus"),
    }
}

#[test]
fn test_parse_args_request_id_with_task_is_run() {
    // When both task and request_id are provided, it's a Run action
    let action = parse_args(&json!({ "task": "do work", "request_id": "abc" })).unwrap();
    match action {
        SubagentAction::Run(args) => assert_eq!(args.task, "do work"),
        _ => unreachable!("expected SubagentAction::Run when both task and request_id given"),
    }
}

#[test]
fn test_schema_includes_new_fields() {
    let tool = make_tool();
    let schema = tool.schema();

    assert_eq!(schema["type"], "object");

    let props = &schema["properties"];
    assert!(props["task"].is_object());
    assert!(props["agent_type"].is_object());
    assert!(props["model"].is_object());
    assert!(props["timeout_secs"].is_object());
    assert!(props["run_in_background"].is_object());
    assert!(props["context_summary"].is_object());
    assert!(props["request_id"].is_object());
    assert!(props["action"].is_object());
    // W10 honest-trim: `name` is gone from the run surface — ephemeral spawns
    // are not addressable teammates. `team_name` survives for the messaging
    // actions only.
    assert!(props["name"].is_null());
    assert!(props["team_name"].is_object());
    assert!(props["to"].is_object());
    assert!(props["text"].is_object());
}

/// W10 honest-trim regression — `name`/`team_name` on a run are rejected
/// loudly (the old registration produced an unreadable dead-letter roster
/// row), never silently accepted or ignored.
#[test]
fn test_parse_args_name_on_run_is_rejected() {
    for input in [
        json!({ "task": "build feature", "name": "builder-1", "team_name": "alpha" }),
        json!({ "task": "build feature", "name": "builder-1" }),
        json!({ "task": "build feature", "team_name": "alpha" }),
    ] {
        let result = parse_args(&input);
        assert!(result.is_err(), "expected rejection for {input}");
        let err = result.unwrap_err();
        assert!(
            err.contains("not addressable teammates"),
            "unexpected error: {err}"
        );
    }
}

/// Review C3 — schema-completing providers emit explicit `null` for every
/// advertised property; null `name`/`team_name` must read as absent, not
/// trip the addressable-teammates rejection.
#[test]
fn test_parse_args_null_name_team_name_read_as_absent() {
    let action = parse_args(&json!({ "task": "build feature", "name": null, "team_name": null }))
        .expect("null name/team_name must parse as absent");
    assert!(matches!(action, SubagentAction::Run(_)));
}

/// The `model` argument is stamped onto the child's requests verbatim, so the
/// schema must not advertise abstract tiers. It used to suggest "'fast', 'deep'",
/// neither of which resolves anywhere — a model that followed the example sent
/// `model: "fast"` to the API and the whole spawn failed.
#[test]
fn schema_model_description_advertises_no_phantom_tiers() {
    let schema = make_tool().schema();
    let desc = schema["properties"]["model"]["description"]
        .as_str()
        .expect("model description present");
    assert!(
        !desc.contains("'fast'") && !desc.contains("'deep'"),
        "model description must not advertise tier vocabulary that resolves nowhere: {desc}"
    );
    assert!(
        desc.contains("provider/model"),
        "the qualified form is the cross-vendor route — it must be discoverable: {desc}"
    );
}

/// A near-miss key must be rejected, not silently ignored: `agent` instead of
/// `agent_type` used to run the DEFAULT role while reporting success, so the
/// caller never learned its role selection was dropped.
#[test]
fn parse_args_rejects_unknown_keys() {
    for (input, offender) in [
        (json!({ "task": "t", "agent": "explore" }), "agent"),
        (json!({ "prompt": "t" }), "prompt"),
        (json!({ "task": "t", "background": true }), "background"),
    ] {
        let err = parse_args(&input).expect_err("unknown key must be rejected");
        assert!(
            err.contains("unknown argument(s)") && err.contains(offender),
            "unexpected error for {input}: {err}"
        );
        assert!(
            err.contains("agent_type"),
            "error must list the accepted arguments: {err}"
        );
    }
}

/// Explicit `null` on an unknown key carries no intent (schema-completing
/// providers emit it) — it must not trip the rejection.
#[test]
fn parse_args_ignores_null_unknown_keys() {
    let action = parse_args(&json!({ "task": "t", "reasoning": null }))
        .expect("null unknown key must read as absent");
    assert!(matches!(action, SubagentAction::Run(_)));
}

/// Drift guard: the parser's accepted-key set and the hand-written schema are
/// two halves of one contract. Every advertised property must be accepted, and
/// every accepted key must be advertised — except `name`, which is deliberately
/// unadvertised so its dedicated rejection message can fire.
#[test]
fn subagent_schema_properties_match_accepted_keys() {
    let schema = make_tool().schema();
    let props = schema["properties"]
        .as_object()
        .expect("schema advertises an object of properties");
    for key in props.keys() {
        assert!(
            super::types::ACCEPTED_ARG_KEYS.contains(&key.as_str()),
            "schema advertises '{key}' but the parser rejects it as unknown"
        );
    }
    for key in super::types::ACCEPTED_ARG_KEYS {
        if *key == "name" {
            continue;
        }
        assert!(
            props.contains_key(*key),
            "parser accepts '{key}' but the schema never advertises it"
        );
    }
}

/// A model-supplied `timeout_secs` is clamped so the child's own wall-clock
/// timeout always fires before the `subagent` tool budget, and `0` can never
/// mean "die before the first turn".
#[test]
fn parse_args_clamps_run_timeout_into_range() {
    let max = crate::tools::budget::builtin_tool_budget_ms("subagent")
        .expect("subagent has a budget row")
        / 1000;

    let action = parse_args(&json!({ "task": "t", "timeout_secs": 0 })).unwrap();
    match action {
        SubagentAction::Run(args) => assert_eq!(args.timeout_secs, 1),
        _ => unreachable!("expected Run"),
    }

    let action = parse_args(&json!({ "task": "t", "timeout_secs": 999_999 })).unwrap();
    match action {
        SubagentAction::Run(args) => {
            assert!(
                args.timeout_secs < max,
                "clamped run timeout {} must leave headroom under the {max}s tool budget",
                args.timeout_secs
            );
        }
        _ => unreachable!("expected Run"),
    }

    // Per-entry batch overrides are clamped by the same ceiling.
    let action = parse_args(&json!({
        "task": "t",
        "batch_tasks": [{ "task": "a", "timeout_secs": 999_999 }, { "task": "b", "timeout_secs": 0 }],
    }))
    .unwrap();
    match action {
        SubagentAction::Run(args) => {
            let batch = args.batch_tasks.expect("batch parsed");
            assert!(batch[0].timeout_secs.expect("clamped") < max);
            assert_eq!(batch[1].timeout_secs, Some(1));
        }
        _ => unreachable!("expected Run"),
    }
}

/// W19 ① — the parse-time clamp is per CHILD and silently assumes one child per
/// call. A batch runs in `ceil(rows / permits)` waves, so a batch clamped only
/// per-child is arithmetically guaranteed to overrun the tool budget and be
/// discarded whole: five full-length children against four permits is two waves,
/// i.e. twice the share.
#[test]
fn wave_aware_cap_keeps_the_whole_batch_inside_the_tool_share() {
    use super::types::{max_run_timeout_secs, wave_aware_child_timeout_cap};
    use crate::agents::subagent_spawner::CHILD_TIMEOUT_GRACE_SECS;
    let share = max_run_timeout_secs();

    // 5 rows / 4 permits = 2 waves.
    let cap = wave_aware_child_timeout_cap(5, 4);
    assert!(
        cap < share,
        "a multi-wave batch must not hand each child the whole share ({cap} vs {share})"
    );
    assert!(
        cap * 2 <= share,
        "two waves of {cap}s must fit the {share}s share"
    );

    // One wave fits flat — shortened only by a timed-out child's grace.
    assert_eq!(
        wave_aware_child_timeout_cap(4, 4),
        share - CHILD_TIMEOUT_GRACE_SECS,
        "a single-wave batch must keep the per-child share minus the grace"
    );

    // Degenerate inputs must never divide by zero nor produce a 0s timeout
    // ("timed out after 0s" before the child ever thinks).
    assert!(wave_aware_child_timeout_cap(0, 0) >= 1);
    assert!(wave_aware_child_timeout_cap(100_000, 1) >= 1);
}

/// A timed-out child gets a grace to close its calls, so every wave can cost
/// its cap plus that grace. The whole batch still has to fit the tool share.
#[test]
fn fanout_budget_contains_every_wave_grace() {
    use super::types::{max_run_timeout_secs, wave_aware_child_timeout_cap, wave_count};
    use crate::agents::subagent_spawner::CHILD_TIMEOUT_GRACE_SECS;
    for rows in [1, 5, 16, 64] {
        for permits in [1, 4] {
            let cap = wave_aware_child_timeout_cap(rows, permits);
            let waves = u64::try_from(wave_count(rows, permits)).unwrap();
            assert!(
                cap <= 1 || (cap + CHILD_TIMEOUT_GRACE_SECS) * waves <= max_run_timeout_secs(),
                "{rows} rows / {permits} permits: cap {cap}s over {waves} waves"
            );
        }
    }
}

/// W2 defense-in-depth — the ghost 'result' action (coached by old announce
/// prompts) parses as check_status instead of erroring.
#[test]
fn test_parse_args_result_alias_reads_as_check_status() {
    let action = parse_args(&json!({ "action": "result", "request_id": "abc-123" })).unwrap();
    match action {
        SubagentAction::CheckStatus(rid) => assert_eq!(rid, "abc-123"),
        _ => unreachable!("expected SubagentAction::CheckStatus for 'result' alias"),
    }
}

#[test]
fn test_parse_args_send_message() {
    let action = parse_args(&json!({
        "action": "send_message",
        "to": "builder-1",
        "text": "please review the PR",
        "team_name": "alpha"
    }))
    .unwrap();

    match action {
        SubagentAction::SendMessage {
            to,
            text,
            team_name,
        } => {
            assert_eq!(to, "builder-1");
            assert_eq!(text, "please review the PR");
            assert_eq!(team_name, "alpha");
        }
        _ => unreachable!("expected SubagentAction::SendMessage"),
    }
}

#[test]
fn test_parse_args_read_inbox() {
    let action = parse_args(&json!({
        "action": "read_inbox",
        "team_name": "alpha"
    }))
    .unwrap();

    match action {
        SubagentAction::ReadInbox { team_name } => {
            assert_eq!(team_name, "alpha");
        }
        _ => unreachable!("expected SubagentAction::ReadInbox"),
    }
}

#[tokio::test]
async fn test_check_status_not_found() {
    let tool = make_tool();
    let result = tool
        .execute(
            json!({ "request_id": "nonexistent" }),
            CancellationToken::new(),
        )
        .await;
    match result {
        ToolResult::Error { error, .. } => {
            assert!(error.contains("No background sub-agent found"));
        }
        _ => unreachable!("expected error for unknown request_id"),
    }
}

#[tokio::test]
async fn test_check_status_completed() {
    let tracker = Arc::new(BackgroundAgentTracker::new());
    tracker.mark_completed("test-id", CompletedOutcome::ok_text("the result"));

    let provider: Arc<dyn AiProvider> = Arc::new(MockAiProvider);
    let chain = crate::harness::chain_context::ChainContext::new();
    let tool = SubagentTool::new(
        provider,
        chain,
        make_registry(),
        tracker,
        in_mem_session(),
        Arc::new(NoopTestToolService),
    );

    let result = tool
        .execute(json!({ "request_id": "test-id" }), CancellationToken::new())
        .await;
    match result {
        ToolResult::Success { output } => {
            assert_eq!(output["status"], "completed");
            assert_eq!(output["result"], "the result");
        }
        _ => unreachable!("expected success with completed status"),
    }
}

#[tokio::test]
async fn test_execute_with_agent_type() {
    let tool = make_tool();
    let result = tool
        .execute(
            json!({
                "task": "explore the codebase",
                "agent_type": "explore"
            }),
            CancellationToken::new(),
        )
        .await;

    match result {
        ToolResult::Success { output } => {
            assert!(output["result"].is_string());
            assert!(output["iterations"].is_number());
            assert!(output["tool_calls_made"].is_number());
        }
        ToolResult::Error { error, .. } => unreachable!("expected success, got error: {}", error),
    }
}

#[tokio::test]
async fn test_execute_with_aliased_agent_type() {
    // A model emitting Claude Code vocabulary ("Explore" capitalized) must
    // resolve to the builtin `explore` agent instead of hard-erroring.
    let tool = make_tool();
    let result = tool
        .execute(
            json!({
                "task": "explore the codebase",
                "agent_type": "Explore"
            }),
            CancellationToken::new(),
        )
        .await;

    match result {
        ToolResult::Success { output } => {
            assert!(output["result"].is_string());
        }
        ToolResult::Error { error, .. } => unreachable!("expected success, got error: {}", error),
    }
}

#[tokio::test]
async fn test_execute_unknown_agent_type() {
    let tool = make_tool();
    let result = tool
        .execute(
            json!({
                "task": "do something",
                "agent_type": "nonexistent_agent"
            }),
            CancellationToken::new(),
        )
        .await;

    match result {
        ToolResult::Error { error, retryable } => {
            assert!(error.contains("Unknown agent_type"));
            assert!(error.contains("nonexistent_agent"));
            assert!(!retryable);
        }
        _ => unreachable!("expected ToolResult::Error"),
    }
}

#[tokio::test]
async fn test_execute_background() {
    let tool = make_tool();
    let result = tool
        .execute(
            json!({
                "task": "background work",
                "run_in_background": true
            }),
            CancellationToken::new(),
        )
        .await;

    match result {
        ToolResult::Success { output } => {
            assert_eq!(output["status"], "running_in_background");
            assert!(output["request_id"].is_string());
            assert!(!output["request_id"].as_str().unwrap().is_empty());
            assert!(output["message"].is_string());
        }
        ToolResult::Error { error, .. } => unreachable!("expected success, got error: {}", error),
    }
}

#[tokio::test]
async fn test_execute_missing_task() {
    let tool = make_tool();
    let result = tool.execute(json!({}), CancellationToken::new()).await;

    match result {
        ToolResult::Error { error, retryable } => {
            assert!(error.contains("missing required field"));
            assert!(!retryable);
        }
        _ => unreachable!("expected ToolResult::Error"),
    }
}

#[test]
fn test_builder_methods() {
    let tool = make_tool();
    // Verify the builder methods compile and don't panic
    let _tool = tool.with_parent_agent_id("test-agent");
}

#[test]
fn with_plugin_registry_builder_smoke() {
    use crate::extension::registry::PluginRegistry;
    let tool =
        make_tool().with_plugin_registry(Arc::new(tokio::sync::RwLock::new(PluginRegistry::new())));
    let _ = tool;
}

#[tokio::test]
async fn test_send_message_without_router() {
    let tool = make_tool();
    let result = tool
        .execute(
            json!({
                "action": "send_message",
                "to": "agent-b",
                "text": "hello",
                "team_name": "alpha"
            }),
            CancellationToken::new(),
        )
        .await;
    match result {
        ToolResult::Error { error, .. } => {
            assert!(
                error.contains("message router"),
                "unexpected error: {error}"
            );
        }
        _ => unreachable!("expected error when message router not configured"),
    }
}

#[tokio::test]
async fn test_read_inbox_without_inbox() {
    let tool = make_tool();
    let result = tool
        .execute(
            json!({
                "action": "read_inbox",
                "team_name": "alpha"
            }),
            CancellationToken::new(),
        )
        .await;
    match result {
        ToolResult::Error { error, .. } => {
            assert!(error.contains("inbox"), "unexpected error: {error}");
        }
        _ => unreachable!("expected error when inbox not configured"),
    }
}

#[tokio::test]
async fn test_execute_success() {
    let tool = make_tool();
    let result = tool
        .execute(json!({ "task": "say hello" }), CancellationToken::new())
        .await;

    match result {
        ToolResult::Success { output } => {
            assert!(output["result"].is_string());
            assert!(output["iterations"].is_number());
            assert!(output["tool_calls_made"].is_number());
            // W6 — the cap signal is always present (false on a clean run).
            assert_eq!(output["hit_iteration_limit"], json!(false));
        }
        ToolResult::Error { error, .. } => unreachable!("expected success, got error: {}", error),
    }
}

/// Stage F — check_status returns a `progress` array for running agents.
#[tokio::test]
async fn check_status_returns_progress_array_when_running() {
    use crate::agents::progress::{ProgressKind, SubagentProgress};
    use std::time::SystemTime;

    let tracker = make_tracker();
    let token = CancellationToken::new();
    tracker.register("rid".into(), token, "task".into());
    tracker.push_progress(
        "rid",
        SubagentProgress {
            step: 1,
            timestamp: SystemTime::now(),
            kind: ProgressKind::ToolCalled,
            tool_name: Some("read_file".into()),
            latency_ms: None,
            preview: None,
        },
    );

    // Build a tool wired to the same tracker.
    let provider: Arc<dyn AiProvider> = Arc::new(MockAiProvider);
    let chain = crate::harness::chain_context::ChainContext::new();
    let tool = SubagentTool::new(
        provider,
        chain,
        make_registry(),
        tracker,
        in_mem_session(),
        Arc::new(NoopTestToolService),
    );

    let result = tool
        .execute(
            serde_json::json!({"action": "check_status", "request_id": "rid"}),
            CancellationToken::new(),
        )
        .await;
    let output = match result {
        ToolResult::Success { output } => output,
        other => unreachable!("expected Success, got {other:?}"),
    };
    let progress = output.get("progress").expect("progress field present");
    assert!(progress.is_array());
    assert_eq!(progress.as_array().unwrap().len(), 1);
}

/// B18 — a *failed* background sub-agent must not reach the parent as a bare
/// error string. The trajectory (what it was doing, how far it got) is compacted
/// into the error the model reads, and the completed entry still answers
/// `progress`. Without the tail carried into `mark_completed`, the parent could
/// only see "Background sub-agent failed: boom" and had no way to tell a
/// first-step crash from a nineteen-step dead end.
#[tokio::test]
async fn check_status_failed_error_carries_progress_trail() {
    use crate::agents::progress::{ProgressKind, SubagentProgress};
    use std::time::SystemTime;

    let tracker = make_tracker();
    tracker.register("rid".into(), CancellationToken::new(), "explore".into());
    for (step, tool) in [(1, "read_file"), (2, "grep"), (3, "bash")] {
        tracker.push_progress(
            "rid",
            SubagentProgress {
                step,
                timestamp: SystemTime::now(),
                kind: ProgressKind::ToolCalled,
                tool_name: Some(tool.into()),
                latency_ms: None,
                preview: None,
            },
        );
    }
    tracker.mark_completed(
        "rid",
        CompletedOutcome::Err("Sub-agent timed out after 120s".into()),
    );

    let provider: Arc<dyn AiProvider> = Arc::new(MockAiProvider);
    let chain = crate::harness::chain_context::ChainContext::new();
    let tool = SubagentTool::new(
        provider,
        chain,
        make_registry(),
        tracker,
        in_mem_session(),
        Arc::new(NoopTestToolService),
    );

    let result = tool
        .execute(
            json!({"action": "check_status", "request_id": "rid"}),
            CancellationToken::new(),
        )
        .await;
    let error = match result {
        ToolResult::Error { error, .. } => error,
        other => unreachable!("a failed child must stay a ToolResult::Error, got {other:?}"),
    };
    assert!(
        error.contains("Sub-agent timed out after 120s"),
        "the original cause must survive: {error}"
    );
    assert!(
        error.contains("bash"),
        "the last tool the child ran must be in the error: {error}"
    );
    assert!(
        error.contains("3 steps"),
        "how far the child got must be in the error: {error}"
    );
}

// -------------------------------------------------------------------------
// batch_tasks: parse + execute (sync vs background)
// -------------------------------------------------------------------------

/// `batch_tasks` must NOT silently force run_in_background=true.
/// Regression for an earlier behavior where batches always ran async,
/// causing the parent LLM to receive request_ids it didn't poll and
/// hallucinate sub-task results.
#[test]
fn batch_tasks_default_keeps_foreground() {
    let action = parse_args(&json!({
        "batch_tasks": [{"task": "a"}, {"task": "b"}]
    }))
    .unwrap();
    match action {
        SubagentAction::Run(args) => {
            assert!(
                !args.run_in_background,
                "batch_tasks must respect default run_in_background=false"
            );
            assert_eq!(args.batch_tasks.as_ref().unwrap().len(), 2);
        }
        _ => unreachable!("expected SubagentAction::Run"),
    }
}

/// Nested batch objects use the same fail-closed unknown-key policy as the
/// top-level arguments, so removed options cannot be silently ignored.
#[test]
fn batch_tasks_reject_unknown_nested_keys_and_accept_known_fields() {
    for key in [
        "synthesize",
        "aggregator_model",
        "synthesis_instruction",
        "proposer_models",
    ] {
        let mut input = json!({ "batch_tasks": [{ "task": "a" }] });
        input["batch_tasks"][0][key] = json!(true);
        let error = parse_args(&input).expect_err("unknown batch key must fail closed");
        assert!(
            error.contains("batch_tasks[0]"),
            "error must identify the nested entry: {error}"
        );
        assert!(
            error.contains(key),
            "error must name the unknown key: {error}"
        );
        assert!(
            error.contains("Accepted arguments:"),
            "nested errors must use the shared accepted-key wording: {error}"
        );
    }

    let action = parse_args(&json!({
        "batch_tasks": [{
            "task": "a",
            "agent_type": "explore",
            "model": "model-a",
            "timeout_secs": 10
        }]
    }))
    .expect("ordinary batch entry must still parse");
    match action {
        SubagentAction::Run(args) => {
            let batch = args.batch_tasks.expect("batch parsed");
            assert_eq!(batch.len(), 1);
            assert_eq!(batch[0].task, "a");
            assert_eq!(batch[0].agent_type.as_deref(), Some("explore"));
            assert_eq!(batch[0].model.as_deref(), Some("model-a"));
            assert_eq!(batch[0].timeout_secs, Some(10));
        }
        _ => unreachable!("expected SubagentAction::Run"),
    }
}

/// Explicit `run_in_background=true` is preserved alongside batch_tasks.
#[test]
fn batch_tasks_explicit_background_preserved() {
    let action = parse_args(&json!({
        "batch_tasks": [{"task": "a"}],
        "run_in_background": true
    }))
    .unwrap();
    match action {
        SubagentAction::Run(args) => assert!(args.run_in_background),
        _ => unreachable!("expected SubagentAction::Run"),
    }
}

/// Sync batch path: tasks fan out in parallel, all complete, response
/// carries an aggregated `results` array (no request_ids, no polling).
#[tokio::test]
async fn execute_batch_sync_returns_aggregated_results() {
    let tool = make_tool();
    let result = tool
        .execute(
            json!({
                "batch_tasks": [
                    {"task": "first task", "agent_type": "explore"},
                    {"task": "second task", "agent_type": "explore"}
                ]
            }),
            CancellationToken::new(),
        )
        .await;

    match result {
        ToolResult::Success { output } => {
            assert_eq!(output["status"], "batch_completed");
            assert_eq!(output["count"], 2);
            let results = output["results"].as_array().expect("results is array");
            assert_eq!(results.len(), 2);
            for (i, r) in results.iter().enumerate() {
                assert_eq!(r["status"], "completed", "task {i} should be completed");
                assert_eq!(r["index"], i);
                assert!(r["result"].is_string(), "task {i} result must be string");
            }
        }
        ToolResult::Error { error, .. } => unreachable!("expected success, got error: {error}"),
    }
}

/// W12 — sync batch children must hold running-only tracker entries: visible to
/// the gateway's session child-walk (`running_runs_of_session`, so a leader
/// cancel reaches them; `session_has_running` reports the parent busy) while in
/// flight, and fully delisted afterwards with NO completed retention (the
/// results are returned inline, so a completed entry would only feed the
/// proactive announce / `list` with duplicates).
#[tokio::test]
async fn sync_batch_registers_running_only_entries() {
    /// Provider that parks until the test releases it, so the test can
    /// observe tracker state while the sync batch is in flight.
    struct GatedProvider {
        gate: Arc<tokio::sync::Semaphore>,
    }
    impl AiProvider for GatedProvider {
        fn process<'a>(
            &'a self,
            _payload: RequestPayload<'a>,
        ) -> Pin<Box<dyn Future<Output = crate::error::Result<ProviderResponse>> + Send + 'a>>
        {
            let gate = self.gate.clone();
            Box::pin(async move {
                let _permit = gate.acquire().await.expect("gate is never closed");
                Ok(ProviderResponse::text_only("gated response".to_string()))
            })
        }
        fn name(&self) -> &str {
            "gated"
        }
        fn color(&self) -> &str {
            "#000000"
        }
    }

    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    let provider: Arc<dyn AiProvider> = Arc::new(GatedProvider { gate: gate.clone() });
    let tracker = make_tracker();
    let root = "agent:w12-batch:peer:user";
    let tool = SubagentTool::new(
        provider,
        crate::harness::chain_context::ChainContext::new(),
        make_registry(),
        tracker.clone(),
        in_mem_session(),
        Arc::new(NoopTestToolService),
    )
    .with_parent_session_id(root);

    let exec = tokio::spawn(async move {
        tool.execute(
            json!({ "batch_tasks": [{"task": "a"}, {"task": "b"}] }),
            CancellationToken::new(),
        )
        .await
    });

    // While the children are parked on the gate the tracker must read the
    // parent session as having running children — so a leader cancel / status
    // query reaches them (this is the whole point of W12).
    let mut saw_running = false;
    for _ in 0..400 {
        if tracker.session_has_running(root) {
            saw_running = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    assert!(
        saw_running,
        "sync batch children must register in the running set"
    );

    // Release the children and let the batch finish.
    gate.add_permits(64);
    let result = exec.await.expect("execute task must not panic");
    match result {
        ToolResult::Success { output } => assert_eq!(output["status"], "batch_completed"),
        ToolResult::Error { error, .. } => unreachable!("expected success, got error: {error}"),
    }

    // RAII delist: nothing left running, and — running-only — nothing
    // retained as completed.
    assert!(
        tracker.list_running(None).is_empty(),
        "sync batch entries must delist when the fan-out settles"
    );
    assert!(
        tracker.all_completed(None).is_empty(),
        "sync path must not retain completed entries (no announce source)"
    );
}

/// Provider that never answers. Children built on it only ever end by a clock
/// or a cancel — which is exactly the shape the batch deadline exists for.
struct NeverAnsweringProvider;

impl AiProvider for NeverAnsweringProvider {
    fn process<'a>(
        &'a self,
        _payload: RequestPayload<'a>,
    ) -> Pin<Box<dyn Future<Output = crate::error::Result<ProviderResponse>> + Send + 'a>> {
        Box::pin(std::future::pending())
    }
    fn name(&self) -> &str {
        "never"
    }
    fn color(&self) -> &str {
        "#000000"
    }
}

/// W19 ① end-to-end: five 1500 s children against four permits are two waves,
/// so each child must be re-clamped to the share that actually fits the tool
/// budget. Before the fix every child kept the full single-child ceiling and the
/// batch was arithmetically certain to blow the tool budget — at which point the
/// dispatch-level `ToolError::Timeout` threw the entire call away.
///
/// Observable through the child's own timeout prose, which names the number it
/// was actually given.
#[tokio::test(start_paused = true)]
async fn sync_batch_reclamps_each_child_to_its_wave_share() {
    use super::types::{max_run_timeout_secs, wave_aware_child_timeout_cap};

    let tool = SubagentTool::new(
        Arc::new(NeverAnsweringProvider),
        crate::harness::chain_context::ChainContext::new(),
        make_registry(),
        make_tracker(),
        in_mem_session(),
        Arc::new(NoopTestToolService),
    );
    let requested = max_run_timeout_secs();
    // W27 — read the permit count off the tool's own semaphore rather than the
    // compile-time default: the cap is configurable now, and production divides
    // by what the semaphore actually holds.
    let permits = tool.background.subagent_semaphore.available_permits();
    let rows = permits + 1;
    let expected_cap = wave_aware_child_timeout_cap(rows, permits);
    assert!(
        expected_cap < requested,
        "test premise: one row more than the permit count is two waves"
    );

    let batch: Vec<_> = (0..rows)
        .map(|i| json!({ "task": format!("row {i}"), "timeout_secs": requested }))
        .collect();
    let result = tool
        .execute(
            json!({ "batch_tasks": batch, "run_in_background": false }),
            CancellationToken::new(),
        )
        .await;

    let ToolResult::Success { output } = result else {
        unreachable!("expected an aggregated batch result, got {result:?}");
    };
    let result_rows = output["results"].as_array().expect("results is array");
    assert_eq!(result_rows.len(), rows);
    for (i, row) in result_rows.iter().enumerate() {
        assert_eq!(row["index"], i, "row order is part of the contract");
        let err = row["error"].as_str().unwrap_or_default();
        assert!(
            err.contains(&format!("timed out after {expected_cap}s")),
            "row {i} must have been given its WAVE share, not the whole \
             single-child ceiling; got: {err}"
        );
    }
}

/// W19 ② + ③: when the batch's wall-clock share elapses, the parent gets the
/// results that DID land plus the indices that did not — not a `ToolError` that
/// discards twenty minutes of finished work (A2: compress the failure into
/// context and let the model decide) — and nothing is left running behind it
/// (a dropped `JoinHandle` DETACHES; a `JoinSet` aborts).
///
/// The stall is built with every permit already held: the spawner's permit wait
/// happens BEFORE its own `tokio::time::timeout` arms, so a queued child is
/// invisible to every per-child clock in the system. That is precisely the case
/// only a batch-level deadline can end.
#[tokio::test(start_paused = true)]
async fn sync_batch_returns_partial_results_and_leaves_nothing_running() {
    let tracker = make_tracker();
    let root = "agent:w19-partial:peer:user";
    let tool = SubagentTool::new(
        Arc::new(NeverAnsweringProvider),
        crate::harness::chain_context::ChainContext::new(),
        make_registry(),
        tracker.clone(),
        in_mem_session(),
        Arc::new(NoopTestToolService),
    )
    .with_parent_session_id(root);

    // Starve the fan-out: every concurrency permit is held for the whole call.
    let permits = u32::try_from(tool.background.subagent_semaphore.available_permits()).unwrap();
    let _held = tool
        .background
        .subagent_semaphore
        .clone()
        .acquire_many_owned(permits)
        .await
        .expect("semaphore is never closed");

    let batch: Vec<_> = (0..5)
        .map(|i| json!({ "task": format!("row {i}"), "timeout_secs": 1500 }))
        .collect();
    // Outer guard: before W19 the join loop had no deadline at all, so this
    // await never returned. The guard turns that hang into a failed assertion.
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(7200),
        tool.execute(
            json!({ "batch_tasks": batch, "run_in_background": false }),
            CancellationToken::new(),
        ),
    )
    .await
    .expect("the batch must give up on its own share, not park forever");

    let ToolResult::Success { output } = result else {
        unreachable!("a stalled batch must return partial results, not an error: {result:?}");
    };
    assert_eq!(
        output["status"], "batch_partial",
        "a batch that ran out of wall clock must not read as completed"
    );
    let incomplete = output["incomplete_indices"]
        .as_array()
        .expect("partial return must name the rows that did not finish");
    assert_eq!(incomplete.len(), 5, "no row could have finished");
    let rows = output["results"].as_array().expect("results is array");
    assert_eq!(rows.len(), 5, "every row keeps a slot, finished or not");
    for (i, row) in rows.iter().enumerate() {
        assert_eq!(row["index"], i);
        assert_ne!(row["status"], "completed", "row {i} cannot be completed");
    }

    // W19 ③ — no detach: the tool does not return until its children are gone.
    assert!(
        !tracker.session_has_running(root),
        "unfinished children must be aborted before the tool returns, not left \
         detached to burn tokens with nobody reading the result"
    );
}

// -------------------------------------------------------------------------
// Synchronous batch execution
// -------------------------------------------------------------------------

/// Provider whose `process` never resolves. Only the harness's cancellation
/// race (fed by the request's CancellationToken) can end the turn — so this
/// proves the *parent-derived* token actually reaches the child harness.
struct PendingProvider;
impl AiProvider for PendingProvider {
    fn process<'a>(
        &'a self,
        _payload: RequestPayload<'a>,
    ) -> Pin<Box<dyn Future<Output = crate::error::Result<ProviderResponse>> + Send + 'a>> {
        Box::pin(async move {
            std::future::pending::<()>().await;
            unreachable!()
        })
    }
    fn name(&self) -> &str {
        "pending"
    }
    fn color(&self) -> &str {
        "#000000"
    }
}

#[tokio::test]
async fn foreground_subagent_cancels_on_parent_token() {
    let parent = CancellationToken::new();
    let provider: Arc<dyn AiProvider> = Arc::new(PendingProvider);
    let chain = crate::harness::chain_context::ChainContext::new();
    let tool = SubagentTool::new(
        provider,
        chain,
        make_registry(),
        make_tracker(),
        in_mem_session(),
        Arc::new(NoopTestToolService),
    )
    .with_cancel_token(parent.clone());

    let handle = tokio::spawn(async move {
        tool.execute(
            serde_json::json!({ "task": "hang", "timeout_secs": 30 }),
            CancellationToken::new(),
        )
        .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    parent.cancel();

    let result = tokio::time::timeout(std::time::Duration::from_secs(3), handle)
        .await
        .expect("foreground subagent did not honor parent cancel within 3s")
        .expect("task join");
    assert!(
        matches!(result, ToolResult::Error { .. }),
        "cancelled subagent must surface an error"
    );
}

/// Gap B follow-up — `execute()`'s per-call `cancel` arg should stop a
/// running subagent even when the run-level `parent_cancel` is still
/// alive. Proves the harness→subagent token bridge actually fires.
#[tokio::test]
async fn foreground_subagent_cancels_on_harness_per_call_token() {
    let parent = CancellationToken::new(); // run-level cancel — stays unfired
    let harness_call = CancellationToken::new(); // per-call cancel — fired below
    let provider: Arc<dyn AiProvider> = Arc::new(PendingProvider);
    let chain = crate::harness::chain_context::ChainContext::new();
    let tool = SubagentTool::new(
        provider,
        chain,
        make_registry(),
        make_tracker(),
        in_mem_session(),
        Arc::new(NoopTestToolService),
    )
    .with_cancel_token(parent.clone());

    let cancel_for_task = harness_call.clone();
    let handle = tokio::spawn(async move {
        tool.execute(
            serde_json::json!({ "task": "hang", "timeout_secs": 30 }),
            cancel_for_task,
        )
        .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    // Cancel ONLY the per-call token. Run-level token stays alive.
    harness_call.cancel();

    let result = tokio::time::timeout(std::time::Duration::from_secs(3), handle)
        .await
        .expect("subagent did not honour per-call harness cancel within 3s")
        .expect("task join");
    assert!(
        matches!(result, ToolResult::Error { .. }),
        "harness-cancelled subagent must surface an error"
    );
    // parent stays unfired — proves the cancellation came from the
    // per-call bridge, not from a transitive run-level fire.
    assert!(!parent.is_cancelled());
}

struct UsageMockProvider;
impl AiProvider for UsageMockProvider {
    fn process<'a>(
        &'a self,
        _payload: RequestPayload<'a>,
    ) -> Pin<Box<dyn Future<Output = crate::error::Result<ProviderResponse>> + Send + 'a>> {
        Box::pin(async {
            Ok(ProviderResponse {
                text: Some("done".into()),
                tool_calls: vec![],
                thinking: None,
                thinking_signature: None,
                stop_reason: crate::providers::adapter::StopReason::EndTurn,
                truncated_tool_call: None,
                provider_error: None,
                usage: Some(crate::providers::adapter::TokenUsage {
                    input_tokens: 10,
                    output_tokens: 5,
                    cache_read_tokens: None,
                    cache_creation_tokens: None,
                    thinking_tokens: None,
                    cost: None,
                }),
                reasoning_replay: None,
            })
        })
    }
    fn name(&self) -> &str {
        "usage-mock"
    }
    fn color(&self) -> &str {
        "#000000"
    }
}

struct CapturingSink(std::sync::Mutex<Vec<crate::harness::trace::LoopTraceEvent>>);
impl crate::harness::TraceSink for CapturingSink {
    fn on_trace(&self, e: &crate::harness::trace::LoopTraceEvent) {
        self.0.lock().unwrap().push(e.clone());
    }
    fn flush(&self) {}
}

#[tokio::test]
async fn foreground_subagent_inherits_trace_sink() {
    let sink = Arc::new(CapturingSink(std::sync::Mutex::new(vec![])));
    let chain = crate::harness::chain_context::ChainContext::new();
    let tool = SubagentTool::new(
        Arc::new(UsageMockProvider),
        chain,
        make_registry(),
        make_tracker(),
        in_mem_session(),
        Arc::new(NoopTestToolService),
    )
    .with_child_sinks(crate::gateway::execution_engine::ChildTraceSinks::for_test(
        sink.clone() as Arc<dyn crate::harness::TraceSink>,
        Arc::new(crate::harness::NoopTraceSink),
    ));

    let _ = tool
        .execute(
            serde_json::json!({ "task": "hi" }),
            CancellationToken::new(),
        )
        .await;

    let events = sink.0.lock().unwrap();
    assert!(
        !events.is_empty(),
        "subagent run must emit trace events into the inherited sink"
    );
}

/// A background child's harness loop emits into the harness sink the tool was
/// handed, through `ForwardingTraceSink`, which also feeds the tracker. In
/// production that sink is the child chain `RunTraceSinks` builds, which ends
/// at the subagent boundary — NOT the parent run's own chain (pinned by the
/// `a_*_never_reaches_the_parents_flow_channel` guards below).
#[tokio::test]
async fn background_subagent_forwards_trace_to_its_harness_sink_and_the_tracker() {
    let sink = Arc::new(CapturingSink(std::sync::Mutex::new(vec![])));
    let chain = crate::harness::chain_context::ChainContext::new();
    let tracker = make_tracker();
    let tool = SubagentTool::new(
        Arc::new(UsageMockProvider),
        chain,
        make_registry(),
        tracker.clone(),
        in_mem_session(),
        Arc::new(NoopTestToolService),
    )
    .with_child_sinks(crate::gateway::execution_engine::ChildTraceSinks::for_test(
        sink.clone() as Arc<dyn crate::harness::TraceSink>,
        Arc::new(crate::harness::NoopTraceSink),
    ));

    let out = tool
        .execute(
            serde_json::json!({ "task": "bg", "run_in_background": true }),
            CancellationToken::new(),
        )
        .await;
    let rid = match out {
        ToolResult::Success { output } => output["request_id"].as_str().unwrap().to_string(),
        other => unreachable!("expected background success, got {other:?}"),
    };

    // Poll until the background task completes (bounded).
    for _ in 0..100 {
        if tracker
            .list_running(None)
            .iter()
            .all(|(id, _, _)| id != &rid)
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(
        !tracker.progress_snapshot(&rid, 50).is_empty(),
        "ForwardingTraceSink must feed the child's progress to the tracker"
    );
    let events = sink.0.lock().unwrap();
    assert!(
        !events.is_empty(),
        "a background child's harness loop must emit into the harness sink it \
         was handed, via ForwardingTraceSink"
    );
}

// =============================================================================
// Subagent trace boundary — driven through the production sink construction
// (`RunTraceSinks`, the one site `run_loop/inner.rs` calls) and a real child.
// =============================================================================

fn tool_with_run_sinks(
    sinks: &crate::gateway::execution_engine::RunTraceSinks,
    tracker: Arc<BackgroundAgentTracker>,
) -> SubagentTool {
    sinks.hand_to_subagents(SubagentTool::new(
        Arc::new(UsageMockProvider),
        crate::harness::chain_context::ChainContext::new(),
        make_registry(),
        tracker,
        in_mem_session(),
        Arc::new(NoopTestToolService),
    ))
}

/// Everything published on the flow channel so far, as trace events.
fn published_traces(
    rx: &mut tokio::sync::broadcast::Receiver<crate::orchestrator::dispatch::FlowStreamEvent>,
) -> Vec<aleph_protocol::AgentTraceEvent> {
    use tokio::sync::broadcast::error::TryRecvError;
    let mut out = Vec::new();
    loop {
        match rx.try_recv() {
            Ok(crate::orchestrator::dispatch::FlowStreamEvent::Trace(event)) => out.push(event),
            Ok(_) => {}
            Err(TryRecvError::Lagged(n)) => panic!("flow receiver lagged by {n}"),
            Err(TryRecvError::Empty | TryRecvError::Closed) => return out,
        }
    }
}

fn turn_started_iterations(events: &[aleph_protocol::AgentTraceEvent]) -> Vec<usize> {
    events
        .iter()
        .filter_map(|e| match e {
            aleph_protocol::AgentTraceEvent::TurnStarted { iteration } => Some(*iteration),
            _ => None,
        })
        .collect()
}

fn has_provider_usage(events: &[aleph_protocol::AgentTraceEvent]) -> bool {
    events
        .iter()
        .any(|e| matches!(e, aleph_protocol::AgentTraceEvent::ProviderUsage { .. }))
}

async fn run_background_child(tool: &SubagentTool, tracker: &BackgroundAgentTracker) -> String {
    let out = tool
        .execute(
            serde_json::json!({ "task": "bg", "run_in_background": true }),
            CancellationToken::new(),
        )
        .await;
    let rid = match out {
        ToolResult::Success { output } => output["request_id"].as_str().unwrap().to_string(),
        other => unreachable!("expected background success, got {other:?}"),
    };
    for _ in 0..200 {
        if tracker
            .list_running(None)
            .iter()
            .all(|(id, _, _)| id != &rid)
        {
            return rid;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    panic!("background child {rid} did not finish");
}

/// A sync child's turns are not the parent run's steps: its `TurnStarted`
/// must never be published on the parent's flow channel (so never become a
/// parent `agent_trace` frame). Red if the child's harness loop is handed the
/// parent run's chain. Red the other way if the parent's own chain stops
/// publishing (the closing `TurnStarted { 7 }`), or if the child never ran
/// (its metered `ProviderUsage` — the accounting exception — is absent).
#[tokio::test]
async fn a_sync_childs_turn_started_never_reaches_the_parents_flow_channel() {
    let (tx, mut rx) = crate::orchestrator::flow_event_channel();
    let sinks = crate::gateway::execution_engine::RunTraceSinks::build(
        Arc::new(crate::harness::NoopTraceSink),
        None,
        &tx,
        Arc::new(AtomicU64::new(1)),
        false,
    );
    let tool = tool_with_run_sinks(&sinks, make_tracker());

    let out = tool
        .execute(
            serde_json::json!({ "task": "hi" }),
            CancellationToken::new(),
        )
        .await;
    assert!(
        matches!(out, ToolResult::Success { .. }),
        "the child must run: {out:?}"
    );

    let child = published_traces(&mut rx);
    assert!(
        has_provider_usage(&child),
        "the child ran and its metered usage kept the parent's live route: {child:?}"
    );
    assert_eq!(
        turn_started_iterations(&child),
        Vec::<usize>::new(),
        "a sync child's TurnStarted reached the parent's flow channel"
    );

    sinks
        .run_sink()
        .on_trace(&crate::harness::trace::LoopTraceEvent::TurnStarted { iteration: 7 });
    assert_eq!(
        turn_started_iterations(&published_traces(&mut rx)),
        vec![7],
        "the parent's own TurnStarted must still be published"
    );
    drop(tx);
}

/// The background twin of the guard above, through `ForwardingTraceSink`.
/// Red if the background child's harness loop reaches the parent run's chain.
/// Red the other way if the parent's own chain stops publishing, if the child
/// never ran (no metered usage), or if the tree side-channel loses its
/// producer (the tracker holds no progress for the child).
#[tokio::test]
async fn a_background_childs_turn_started_never_reaches_the_parents_flow_channel() {
    let (tx, mut rx) = crate::orchestrator::flow_event_channel();
    let sinks = crate::gateway::execution_engine::RunTraceSinks::build(
        Arc::new(crate::harness::NoopTraceSink),
        None,
        &tx,
        Arc::new(AtomicU64::new(1)),
        false,
    );
    let tracker = make_tracker();
    let tool = tool_with_run_sinks(&sinks, tracker.clone());

    let rid = run_background_child(&tool, &tracker).await;

    assert!(
        !tracker.progress_snapshot(&rid, 50).is_empty(),
        "the child's progress must still reach the tracker"
    );
    let child = published_traces(&mut rx);
    assert!(
        has_provider_usage(&child),
        "the child ran and its metered usage kept the parent's live route: {child:?}"
    );
    assert_eq!(
        turn_started_iterations(&child),
        Vec::<usize>::new(),
        "a background child's TurnStarted reached the parent's flow channel"
    );

    sinks
        .run_sink()
        .on_trace(&crate::harness::trace::LoopTraceEvent::TurnStarted { iteration: 7 });
    assert_eq!(
        turn_started_iterations(&published_traces(&mut rx)),
        vec![7],
        "the parent's own TurnStarted must still be published"
    );
    drop(tx);
}

/// A parent task row plus a persistence probe over it, and the run's sinks
/// built on that probe exactly as `run_loop/inner.rs` builds them.
async fn persisted_parent() -> (
    Arc<crate::resilience::StateDatabase>,
    crate::gateway::execution_engine::PersistenceProbe,
    crate::gateway::execution_engine::RunTraceSinks,
    tokio::sync::broadcast::Sender<crate::orchestrator::dispatch::FlowStreamEvent>,
) {
    let db = Arc::new(crate::resilience::StateDatabase::in_memory().unwrap());
    db.insert_agent_task(&crate::resilience::AgentTask::new(
        "parent-run",
        "session-1",
        "main",
        "parent turn",
        crate::resilience::RiskLevel::High,
    ))
    .await
    .unwrap();
    let probe = crate::gateway::execution_engine::PersistenceProbe::new(db.clone(), "parent-run");
    let (tx, _rx) = crate::orchestrator::flow_event_channel();
    let sinks = crate::gateway::execution_engine::RunTraceSinks::build(
        probe.sink(),
        None,
        &tx,
        Arc::new(AtomicU64::new(1)),
        false,
    );
    (db, probe, sinks, tx)
}

/// The parent task's persisted rows once `ready` holds. Row writes are
/// spawned tasks, and a sink `flush()` from inside the child run moves the
/// pending ones into a spawned flush the probe cannot await — so wait for the
/// markers, then re-read once more to catch any write still in flight.
async fn settled_rows(
    db: &crate::resilience::StateDatabase,
    probe: &crate::gateway::execution_engine::PersistenceProbe,
    ready: fn(&[aleph_protocol::AgentTraceEvent]) -> bool,
) -> Vec<aleph_protocol::AgentTraceEvent> {
    let read = || async move {
        db.get_traces_by_task("parent-run")
            .await
            .unwrap()
            .into_iter()
            .map(|t| t.event)
            .collect::<Vec<_>>()
    };
    for _ in 0..100 {
        probe.drain().await;
        if ready(&read().await) {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            probe.drain().await;
            return read().await;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    panic!("parent task rows never became ready: {:?}", read().await);
}

/// A child's harness-loop events are never persisted as rows of the PARENT's
/// task (`trace.by_runs` would replay them as the parent's own steps). Red if
/// the child's harness loop is handed the parent run's chain: the child's
/// `TurnStarted { 1 }` lands beside the parent's `TurnStarted { 7 }`. Red the
/// other way if the parent's own event stops persisting.
#[tokio::test]
async fn a_childs_turn_started_is_not_persisted_under_the_parents_task() {
    let (db, probe, sinks, _tx) = persisted_parent().await;
    let tool = tool_with_run_sinks(&sinks, make_tracker());

    let out = tool
        .execute(
            serde_json::json!({ "task": "hi" }),
            CancellationToken::new(),
        )
        .await;
    assert!(
        matches!(out, ToolResult::Success { .. }),
        "the child must run: {out:?}"
    );
    sinks
        .run_sink()
        .on_trace(&crate::harness::trace::LoopTraceEvent::TurnStarted { iteration: 7 });

    // Ready once the parent's marker and the child's metered usage (proof the
    // child ran, emitted after its first TurnStarted) are both written.
    let rows = settled_rows(&db, &probe, |rows| {
        turn_started_iterations(rows).contains(&7) && has_provider_usage(rows)
    })
    .await;
    assert_eq!(
        turn_started_iterations(&rows),
        vec![7],
        "only the parent's own TurnStarted may be persisted under its task: {rows:?}"
    );
}

/// CONTROL — the other direction of the same gate: a child's ACCOUNTING
/// events (its `MeteringProvider`s' `ProviderUsage`) keep the parent-task
/// route and are still persisted under the parent's task, where `teams.usage` and the
/// doctor's cache checks count them. Green before and after the cut by
/// design; red if the cut takes the accounting route with it (the child's
/// metering handed the child chain, or no accounting sink at all).
#[tokio::test]
async fn a_childs_provider_usage_is_still_persisted_under_the_parents_task() {
    let (db, probe, sinks, _tx) = persisted_parent().await;
    let tool = tool_with_run_sinks(&sinks, make_tracker());

    let out = tool
        .execute(
            serde_json::json!({ "task": "hi" }),
            CancellationToken::new(),
        )
        .await;
    assert!(
        matches!(out, ToolResult::Success { .. }),
        "the child must run: {out:?}"
    );
    // `settled_rows` panics (red) when the usage row never appears.
    let rows = settled_rows(&db, &probe, has_provider_usage).await;
    assert!(
        has_provider_usage(&rows),
        "the child's provider usage must be persisted under the parent's task: {rows:?}"
    );
}

/// P1 data isolation: `spawn_background`'s `tokio::spawn` must re-seed the
/// scope and project-root task-locals inside the spawned task — otherwise a
/// background subagent's memory reads silently fall back to the unscoped /
/// wrong-project namespace regardless of what the parent run was scoped to.
#[tokio::test]
async fn background_subagent_reseeds_scope_and_project_root() {
    use crate::scope::ScopeAttribution;
    use std::path::PathBuf;

    /// Captures the ambient scope + project root observed at provider-call
    /// time — i.e. from inside the task `spawn_background` spawns.
    struct ScopeCapturingProvider {
        observed: Arc<std::sync::Mutex<Option<(Option<ScopeAttribution>, Option<PathBuf>)>>>,
    }

    impl AiProvider for ScopeCapturingProvider {
        fn process<'a>(
            &'a self,
            _payload: RequestPayload<'a>,
        ) -> Pin<Box<dyn Future<Output = crate::error::Result<ProviderResponse>> + Send + 'a>>
        {
            let observed = self.observed.clone();
            Box::pin(async move {
                *observed.lock().unwrap() = Some((
                    crate::scope::current_scope(),
                    crate::projects::current_project_root(),
                ));
                Ok(ProviderResponse::text_only("mock response".to_string()))
            })
        }

        fn name(&self) -> &str {
            "scope-capture"
        }

        fn color(&self) -> &str {
            "#000000"
        }
    }

    let observed: Arc<std::sync::Mutex<Option<(Option<ScopeAttribution>, Option<PathBuf>)>>> =
        Arc::new(std::sync::Mutex::new(None));
    let chain = crate::harness::chain_context::ChainContext::new();
    let tracker = make_tracker();
    let tool = SubagentTool::new(
        Arc::new(ScopeCapturingProvider {
            observed: observed.clone(),
        }),
        chain,
        make_registry(),
        tracker.clone(),
        in_mem_session(),
        Arc::new(NoopTestToolService),
    );

    let (_scratch, dir) = crate::utils::scratch::scratch_root();
    let attr = ScopeAttribution::personal("u-alice");

    let rid = crate::scope::with_scope(
        Some(attr),
        crate::projects::with_project_root(Some(dir.clone()), async {
            let out = tool
                .execute(
                    json!({ "task": "bg", "run_in_background": true }),
                    CancellationToken::new(),
                )
                .await;
            match out {
                ToolResult::Success { output } => {
                    output["request_id"].as_str().unwrap().to_string()
                }
                other => unreachable!("expected background success, got {other:?}"),
            }
        }),
    )
    .await;

    // Poll until the background task completes (bounded).
    for _ in 0..100 {
        if tracker
            .list_running(None)
            .iter()
            .all(|(id, _, _)| id != &rid)
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }

    let (seen_scope, seen_root) = observed
        .lock()
        .unwrap()
        .clone()
        .expect("provider must have been invoked inside the spawned task");
    assert_eq!(
        seen_scope.map(|a| a.owner_user_id),
        Some("u-alice".to_string()),
        "scope must be re-seeded inside the tokio::spawn boundary"
    );
    assert_eq!(
        seen_root,
        Some(dir),
        "project root must be re-seeded inside the tokio::spawn boundary"
    );
}

/// W1 — the SYNC parallel fan-out spawns one `tokio::spawn` per batch row and
/// must re-seed the same task-locals `spawn_background` does. Before the fix
/// the sync branch captured nothing, so every batch subagent's memory writes
/// landed in the unscoped default partition instead of the parent run's room /
/// personal one — silently, with the batch result looking perfectly normal.
#[tokio::test]
async fn sync_batch_subagents_reseed_scope_and_project_root() {
    use crate::scope::ScopeAttribution;
    use std::path::PathBuf;

    /// Captures the ambient scope + project root observed at provider-call
    /// time — i.e. from inside the tasks the sync fan-out spawns.
    struct ScopeCapturingProvider {
        observed: Arc<std::sync::Mutex<Vec<(Option<ScopeAttribution>, Option<PathBuf>)>>>,
    }

    impl AiProvider for ScopeCapturingProvider {
        fn process<'a>(
            &'a self,
            _payload: RequestPayload<'a>,
        ) -> Pin<Box<dyn Future<Output = crate::error::Result<ProviderResponse>> + Send + 'a>>
        {
            let observed = self.observed.clone();
            Box::pin(async move {
                observed.lock().unwrap().push((
                    crate::scope::current_scope(),
                    crate::projects::current_project_root(),
                ));
                Ok(ProviderResponse::text_only("mock response".to_string()))
            })
        }

        fn name(&self) -> &str {
            "scope-capture-batch"
        }

        fn color(&self) -> &str {
            "#000000"
        }
    }

    let observed: Arc<std::sync::Mutex<Vec<(Option<ScopeAttribution>, Option<PathBuf>)>>> =
        Arc::new(std::sync::Mutex::new(Vec::new()));
    let chain = crate::harness::chain_context::ChainContext::new();
    let tool = SubagentTool::new(
        Arc::new(ScopeCapturingProvider {
            observed: observed.clone(),
        }),
        chain,
        make_registry(),
        make_tracker(),
        in_mem_session(),
        Arc::new(NoopTestToolService),
    );

    let (_scratch, dir) = crate::utils::scratch::scratch_root();
    let attr = ScopeAttribution::personal("u-batch");

    let result = crate::scope::with_scope(
        Some(attr),
        crate::projects::with_project_root(Some(dir.clone()), async {
            tool.execute(
                json!({
                    "batch_tasks": [
                        { "task": "one" },
                        { "task": "two" }
                    ],
                    "run_in_background": false
                }),
                CancellationToken::new(),
            )
            .await
        }),
    )
    .await;
    assert!(
        matches!(result, ToolResult::Success { .. }),
        "sync batch must succeed, got {result:?}"
    );

    let seen = observed.lock().unwrap().clone();
    assert!(
        !seen.is_empty(),
        "provider must have been invoked inside the spawned fan-out tasks"
    );
    for (scope, root) in seen {
        assert_eq!(
            scope.map(|a| a.owner_user_id),
            Some("u-batch".to_string()),
            "scope must be re-seeded inside each sync fan-out tokio::spawn"
        );
        assert_eq!(
            root,
            Some(dir.clone()),
            "project root must be re-seeded inside each sync fan-out tokio::spawn"
        );
    }
}

/// Async batch path: explicit run_in_background=true returns request_ids
/// without awaiting sub-task completion.
#[tokio::test]
async fn execute_batch_background_returns_request_ids() {
    let tool = make_tool();
    let result = tool
        .execute(
            json!({
                "batch_tasks": [{"task": "x"}, {"task": "y"}],
                "run_in_background": true
            }),
            CancellationToken::new(),
        )
        .await;

    match result {
        ToolResult::Success { output } => {
            assert_eq!(output["status"], "batch_running_in_background");
            assert_eq!(output["count"], 2);
            let ids = output["request_ids"]
                .as_array()
                .expect("request_ids is array");
            assert_eq!(ids.len(), 2);
            for id in ids {
                let s = id.as_str().expect("request_id is string");
                assert!(!s.is_empty());
            }
        }
        ToolResult::Error { error, .. } => unreachable!("expected success, got error: {error}"),
    }
}

// -------------------------------------------------------------------------
// list action + non-destructive completed reads
// -------------------------------------------------------------------------

#[test]
fn parse_args_list_action() {
    let action = parse_args(&json!({ "action": "list" })).unwrap();
    assert!(
        matches!(action, SubagentAction::List),
        "action=list must parse to SubagentAction::List"
    );
}

/// `list` enumerates running and completed background sub-agents so the
/// parent can recover request_ids it no longer holds.
#[tokio::test]
async fn execute_list_enumerates_background_agents() {
    let tracker = make_tracker();
    let token = CancellationToken::new();
    tracker.register("run-1".into(), token, "still going".into());
    tracker.mark_completed("done-1", CompletedOutcome::ok_text("finished"));

    let provider: Arc<dyn AiProvider> = Arc::new(MockAiProvider);
    let chain = crate::harness::chain_context::ChainContext::new();
    let tool = SubagentTool::new(
        provider,
        chain,
        make_registry(),
        tracker,
        in_mem_session(),
        Arc::new(NoopTestToolService),
    );

    let result = tool
        .execute(json!({ "action": "list" }), CancellationToken::new())
        .await;
    match result {
        ToolResult::Success { output } => {
            assert_eq!(output["running_count"], 1);
            assert_eq!(output["completed_count"], 1);
            assert_eq!(output["running"][0]["request_id"], "run-1");
            assert_eq!(output["completed"][0]["request_id"], "done-1");
            assert_eq!(output["completed"][0]["status"], "completed");
        }
        other => unreachable!("expected Success, got {other:?}"),
    }
}

/// Re-checking a completed background sub-agent must keep returning the
/// result — the read is non-destructive (regression: `take_result` used
/// to consume the entry, so the second poll said "not found").
#[tokio::test]
async fn check_status_completed_is_repeatable() {
    let tracker = make_tracker();
    tracker.mark_completed("rid", CompletedOutcome::ok_text("the answer"));

    let provider: Arc<dyn AiProvider> = Arc::new(MockAiProvider);
    let chain = crate::harness::chain_context::ChainContext::new();
    let tool = SubagentTool::new(
        provider,
        chain,
        make_registry(),
        tracker,
        in_mem_session(),
        Arc::new(NoopTestToolService),
    );

    for poll in 1..=2 {
        let result = tool
            .execute(
                json!({ "action": "check_status", "request_id": "rid" }),
                CancellationToken::new(),
            )
            .await;
        match result {
            ToolResult::Success { output } => {
                assert_eq!(output["status"], "completed", "poll {poll}");
                assert_eq!(output["result"], "the answer", "poll {poll}");
            }
            other => unreachable!("poll {poll}: expected Success, got {other:?}"),
        }
    }
}

/// Completed-agent `check_status` reports the same run metrics the
/// foreground spawn path returns (parity — background no longer drops
/// `iterations` / `tool_calls_made` / `total_tokens`).
#[tokio::test]
async fn check_status_completed_reports_run_metrics() {
    let tracker = make_tracker();
    tracker.mark_completed(
        "rid",
        CompletedOutcome::Ok {
            final_text: "done".into(),
            iterations: 4,
            tool_calls_made: 9,
            total_tokens: 555,
        },
    );

    let provider: Arc<dyn AiProvider> = Arc::new(MockAiProvider);
    let chain = crate::harness::chain_context::ChainContext::new();
    let tool = SubagentTool::new(
        provider,
        chain,
        make_registry(),
        tracker,
        in_mem_session(),
        Arc::new(NoopTestToolService),
    );

    let result = tool
        .execute(
            json!({ "action": "check_status", "request_id": "rid" }),
            CancellationToken::new(),
        )
        .await;
    match result {
        ToolResult::Success { output } => {
            assert_eq!(output["iterations"], 4);
            assert_eq!(output["tool_calls_made"], 9);
            assert_eq!(output["total_tokens"], 555);
        }
        other => unreachable!("expected Success, got {other:?}"),
    }
}

// -------------------------------------------------------------------------
// wait action — event-driven blocking on background sub-agents
// -------------------------------------------------------------------------

/// Build a tool over a caller-supplied tracker so tests can pre-populate it.
fn tool_with_tracker(tracker: Arc<BackgroundAgentTracker>) -> SubagentTool {
    let provider: Arc<dyn AiProvider> = Arc::new(MockAiProvider);
    let chain = crate::harness::chain_context::ChainContext::new();
    SubagentTool::new(
        provider,
        chain,
        make_registry(),
        tracker,
        in_mem_session(),
        Arc::new(NoopTestToolService),
    )
}

#[test]
fn parse_wait_single_multi_and_empty() {
    // Single request_id → one-element set, default timeout.
    match parse_args(&json!({ "action": "wait", "request_id": "r1" })).unwrap() {
        SubagentAction::Wait {
            request_ids,
            timeout_secs,
        } => {
            assert_eq!(request_ids, vec!["r1".to_string()]);
            assert_eq!(timeout_secs, 120);
        }
        other => unreachable!("expected Wait, got {other:?}"),
    }
    // request_ids array → multi set (blanks dropped); timeout clamped to ceiling.
    match parse_args(&json!({
        "action": "wait",
        "request_ids": ["a", "b", "  ", "c"],
        "timeout_secs": 100_000
    }))
    .unwrap()
    {
        SubagentAction::Wait {
            request_ids,
            timeout_secs,
        } => {
            assert_eq!(
                request_ids,
                vec!["a".to_string(), "b".to_string(), "c".to_string()]
            );
            assert_eq!(timeout_secs, 600);
        }
        other => unreachable!("expected Wait, got {other:?}"),
    }
    // Neither field → error.
    assert!(parse_args(&json!({ "action": "wait" })).is_err());
}

#[tokio::test]
async fn wait_action_returns_completed_and_consumes() {
    let tracker = make_tracker();
    tracker.mark_completed("rid", CompletedOutcome::ok_text("the answer"));
    let tool = tool_with_tracker(tracker.clone());

    let result = tool
        .execute(
            json!({ "action": "wait", "request_id": "rid", "timeout_secs": 5 }),
            CancellationToken::new(),
        )
        .await;
    match result {
        ToolResult::Success { output } => {
            assert_eq!(output["status"], "completed");
            assert_eq!(output["result"], "the answer");
        }
        other => unreachable!("expected Success, got {other:?}"),
    }
    // wait consumed the result → the announce would now skip re-delivering it.
    assert!(tracker.is_consumed("rid"));
}

/// W9 regression — cancelling an already-finished child delivers its result,
/// so it must mark the result consumed (like check_status / wait) or the
/// proactive announce burns a fresh parent turn re-delivering it.
#[tokio::test]
async fn cancel_on_already_completed_marks_consumed() {
    let tracker = make_tracker();
    tracker.mark_completed("rid", CompletedOutcome::ok_text("done early"));
    let tool = tool_with_tracker(tracker.clone());

    let result = tool
        .execute(
            json!({ "action": "cancel", "request_id": "rid" }),
            CancellationToken::new(),
        )
        .await;
    match result {
        ToolResult::Success { output } => {
            assert_eq!(output["status"], "already_completed");
            assert_eq!(output["result"], "done early");
        }
        other => unreachable!("expected already_completed Success, got {other:?}"),
    }
    assert!(
        tracker.is_consumed("rid"),
        "cancel's already-completed branch must dedup with the announce"
    );
}

#[tokio::test]
async fn wait_action_reports_still_running_on_timeout() {
    let tracker = make_tracker();
    tracker.register("rid".into(), CancellationToken::new(), "long job".into());
    let tool = tool_with_tracker(tracker);

    // timeout_secs clamps to a 1s minimum; the job never finishes in-window.
    let result = tool
        .execute(
            json!({ "action": "wait", "request_id": "rid", "timeout_secs": 1 }),
            CancellationToken::new(),
        )
        .await;
    match result {
        ToolResult::Success { output } => {
            assert_eq!(output["status"], "still_running");
            assert_eq!(output["request_id"], "rid");
        }
        other => unreachable!("expected still_running Success, got {other:?}"),
    }
}

#[tokio::test]
async fn wait_action_unknown_id_errors() {
    let tool = make_tool();
    let result = tool
        .execute(
            json!({ "action": "wait", "request_id": "ghost", "timeout_secs": 1 }),
            CancellationToken::new(),
        )
        .await;
    assert!(matches!(result, ToolResult::Error { .. }));
}

#[tokio::test]
async fn wait_action_multi_returns_first_completion() {
    let tracker = make_tracker();
    tracker.register("a".into(), CancellationToken::new(), "slow".into());
    tracker.mark_completed("b", CompletedOutcome::ok_text("b-first"));
    let tool = tool_with_tracker(tracker.clone());

    let result = tool
        .execute(
            json!({ "action": "wait", "request_ids": ["a", "b"], "timeout_secs": 5 }),
            CancellationToken::new(),
        )
        .await;
    match result {
        ToolResult::Success { output } => {
            assert_eq!(output["status"], "completed");
            assert_eq!(output["request_id"], "b");
            assert_eq!(output["result"], "b-first");
        }
        other => unreachable!("expected Success, got {other:?}"),
    }
    // Only the finished id is consumed; the still-running sibling is not.
    assert!(tracker.is_consumed("b"));
    assert!(!tracker.is_consumed("a"));
}

/// Foreground and batch calls use the same guard to retire the per-call
/// cancellation watcher when execution unwinds.
///
/// ```ignore
/// let token = self.cancel_for_child_with(harness);
/// let _guard = CancelGuard::new(token.clone());
/// ```
///
/// Leaving the token live on unwind leaves the watcher parked on either the
/// harness cancellation or the child cancellation.
///
/// This test exercises the EXACT shape against the real
/// `cancel_for_child_with` API and asserts both halves of the contract:
///   - WITHOUT guard on panic: token stays live, watcher stays parked
///   - WITH    guard on panic: token is cancelled, watcher exits
///
/// Sequential arms — the first arm's leaked task must not influence the
/// second arm's observation, so they run in distinct scopes with their
/// own cancellation tokens.
#[tokio::test]
async fn wiring_proof_guard_terminates_bridge_on_unwind() {
    use super::spawn::CancelGuard;

    let tool = make_tool();

    // ─── Arm 1: WITHOUT guard → watcher must stay parked ─────────────
    {
        let harness = CancellationToken::new();
        let token = tool.cancel_for_child_with(&harness);
        let probe = token.clone();
        let token_w = token.clone();
        let harness_w = harness.clone();
        let exited = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let exited_w = exited.clone();
        let watcher = tokio::spawn(async move {
            tokio::select! {
                _ = harness_w.cancelled() => {}
                _ = token_w.cancelled() => {}
            }
            exited_w.store(true, std::sync::atomic::Ordering::SeqCst);
        });

        let result = futures::FutureExt::catch_unwind(std::panic::AssertUnwindSafe(async move {
            let _hold = token;
            panic!("simulated runtime.run panic (no guard)");
        }))
        .await;
        assert!(result.is_err(), "arm1: scope must have panicked");

        tokio::time::sleep(std::time::Duration::from_millis(80)).await;
        assert!(
            !probe.is_cancelled(),
            "arm1 control: without guard, token must NOT be cancelled on unwind"
        );
        assert!(
            !exited.load(std::sync::atomic::Ordering::SeqCst),
            "arm1 control: without guard, bridge watcher must remain parked"
        );

        harness.cancel();
        let _ = tokio::time::timeout(std::time::Duration::from_millis(100), watcher).await;
    }

    // ─── Arm 2: WITH guard → watcher must exit ───────────────────────
    {
        let harness = CancellationToken::new();
        let token = tool.cancel_for_child_with(&harness);
        let probe = token.clone();
        let token_w = token.clone();
        let harness_w = harness.clone();
        let exited = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let exited_w = exited.clone();
        let watcher = tokio::spawn(async move {
            tokio::select! {
                _ = harness_w.cancelled() => {}
                _ = token_w.cancelled() => {}
            }
            exited_w.store(true, std::sync::atomic::Ordering::SeqCst);
        });

        let token_g = token;
        let result = futures::FutureExt::catch_unwind(std::panic::AssertUnwindSafe(async move {
            let _guard = CancelGuard::new(token_g);
            panic!("simulated runtime.run panic (with guard)");
        }))
        .await;
        assert!(result.is_err(), "arm2: scope must have panicked");

        let _ = tokio::time::timeout(std::time::Duration::from_millis(200), watcher)
            .await
            .expect("arm2: watcher must exit well before the timeout");
        assert!(
            probe.is_cancelled(),
            "arm2: guard must have cancelled the bridge token on unwind"
        );
        assert!(
            exited.load(std::sync::atomic::Ordering::SeqCst),
            "arm2: bridge watcher must have exited"
        );
    }
}

// ─────────────────────────────────────────────────────────────────────────
// §4.11 round-8 — wait cancellability, fan-out drain terminal, announce
// dedup at cancel, and the scoped/compact `list` directory.
// ─────────────────────────────────────────────────────────────────────────

/// Build a tool whose background sub-agents are owned by `session`.
impl SubagentTool {
    pub(crate) fn for_batch_test(tracker: Arc<BackgroundAgentTracker>, session: &str) -> Self {
        tool_for_session(tracker, session)
    }
}

fn tool_for_session(tracker: Arc<BackgroundAgentTracker>, session: &str) -> SubagentTool {
    let provider: Arc<dyn AiProvider> = Arc::new(MockAiProvider);
    SubagentTool::new(
        provider,
        crate::harness::chain_context::ChainContext::new(),
        make_registry(),
        tracker,
        in_mem_session(),
        Arc::new(NoopTestToolService),
    )
    .with_parent_session_id(session)
}

/// Register a background agent owned by `session`.
fn register_owned(tracker: &BackgroundAgentTracker, id: &str, session: &str) {
    tracker.register_with_meta(
        id.to_string(),
        CancellationToken::new(),
        format!("task {id}"),
        crate::agents::background_tracker::SpawnMeta {
            root_session: session.to_string(),
            depth: 1,
            ..Default::default()
        },
    );
}

/// A parked `wait` must observe the harness cancel token.
///
/// It used to ignore it entirely, so a `/stop` landing on a run that was inside
/// `wait(timeout_secs=600)` left that run wedged in the sleep for up to ten more
/// minutes. Asserted against a wall clock, because "the token is passed in" is
/// exactly the kind of wiring that can be present and still not connected.
#[tokio::test]
async fn wait_returns_promptly_when_the_harness_cancels() {
    let tracker = make_tracker();
    register_owned(&tracker, "slow-child", "sess-cancel");
    let tool = tool_for_session(tracker, "sess-cancel");

    let cancel = CancellationToken::new();
    let fire = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        fire.cancel();
    });

    let started = std::time::Instant::now();
    let result = tool
        .execute(
            json!({ "action": "wait", "request_id": "slow-child", "timeout_secs": 600 }),
            cancel,
        )
        .await;
    let elapsed = started.elapsed();

    assert!(
        elapsed < std::time::Duration::from_secs(10),
        "a cancelled wait must not run out its window (took {elapsed:?})"
    );
    match result {
        // Not an Error: nothing failed. Reporting a failure would feed the
        // harness failure counter and the cross-batch memo a verdict about a
        // call that was merely interrupted.
        ToolResult::Success { output } => {
            assert_eq!(output["status"], "wait_interrupted");
            assert_eq!(output["still_running"][0]["request_id"], "slow-child");
        }
        other => unreachable!("expected an interrupted-wait report, got {other:?}"),
    }
}

/// Round-8 — an interrupted `wait` over a set that contains unknown ids
/// must surface them via `unknown_request_ids`, mirroring the success
/// path's `annotate_unknown` so a typo'd id is diagnosed even when the
/// parent cancels the wait instead of waiting it out. Without this the
/// only signal of a typo is the absence of an entry in `still_running`,
/// which reads to the model as "no children left" rather than "you got
/// the request_id wrong".
#[tokio::test]
async fn wait_cancelled_carries_unknown_request_ids() {
    let tracker = make_tracker();
    register_owned(&tracker, "real", "sess-cancel-unknown");
    let tool = tool_for_session(tracker, "sess-cancel-unknown");

    let cancel = CancellationToken::new();
    let fire = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        fire.cancel();
    });

    let result = tool
        .execute(
            json!({
                "action": "wait",
                "request_ids": ["real", "typo-a", "typo-b"],
                "timeout_secs": 600,
            }),
            cancel,
        )
        .await;
    match result {
        ToolResult::Success { output } => {
            assert_eq!(output["status"], "wait_interrupted");
            let still: Vec<&str> = output["still_running"]
                .as_array()
                .expect("still_running is an array")
                .iter()
                .map(|r| r["request_id"].as_str().expect("request_id is a string"))
                .collect();
            assert_eq!(still, vec!["real"], "live ids stay listed as still_running");
            let unknown: Vec<&str> = output["unknown_request_ids"]
                .as_array()
                .expect("unknown_request_ids is an array")
                .iter()
                .map(|v| v.as_str().expect("id is a string"))
                .collect();
            let mut got = unknown.clone();
            got.sort_unstable();
            assert_eq!(
                got,
                vec!["typo-a", "typo-b"],
                "typo'd ids must surface on the interrupted-wait report"
            );
        }
        other => unreachable!("expected an interrupted-wait report, got {other:?}"),
    }
}

/// Scope `body` inside a `TURN_CONTEXT` for `session`, the way
/// `ScopedToolService::execute` does in production — which is where the wait's
/// steer watch reads its session from.
async fn in_turn_on<T>(session: &crate::routing::session_key::SessionKey, body: T) -> T::Output
where
    T: std::future::Future,
{
    use crate::tools::turn_context::{TurnContext, TURN_CONTEXT};
    TURN_CONTEXT
        .scope(
            TurnContext {
                session_key: session.clone(),
                run_id: String::new(),
                channel_id: String::new(),
                conversation_id: String::new(),
                caller_role: None,
                channel_tool_permissions: None,
                unattended: false,
                plan_gate: None,
                side_question: false,
                telecom_authority: None,
            },
            body,
        )
        .await
}

/// Round-10 — a parked `wait` must also observe a **mid-loop steer**, not only
/// the cancel token (codex `WaitOutcome::Steered` parity).
///
/// The message is already durably in the session log and the caller was told
/// the send succeeded; what the steer cannot do on its own is shorten this
/// park, and the park is the turn. Without the arm this call sits for its full
/// 600 s window while the user's correction goes unread — no error, no failing
/// test, just an agent that ignores its user for ten minutes.
///
/// Asserted against a wall clock and on the **consumer** end (the wait really
/// came back, and came back saying *why*): "the signal is published" is exactly
/// the kind of wiring that can be present and still not connected. Deleting the
/// `steer.steered()` arm from `loop_tool.rs` makes this hang to the 10 s bound
/// and fail.
#[tokio::test]
async fn wait_returns_promptly_when_the_user_steers() {
    use crate::routing::session_key::SessionKey;

    let session = SessionKey::peer("main", "steer-wakes-wait");
    let tracker = make_tracker();
    register_owned(&tracker, "slow-child", "sess-steer");
    let tool = tool_for_session(tracker, "sess-steer");

    let steered = session.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        crate::session::steer_signal::note_steer(&steered);
    });

    let started = std::time::Instant::now();
    // Bounded, not merely measured: with the arm removed this call parks for
    // its full 600 s, and a test that WEDGES for ten minutes costs the whole
    // suite its signal — a red test has to be red quickly.
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        in_turn_on(
            &session,
            tool.execute(
                json!({ "action": "wait", "request_id": "slow-child", "timeout_secs": 600 }),
                CancellationToken::new(),
            ),
        ),
    )
    .await
    .expect("a steered wait must not run out its window");
    let elapsed = started.elapsed();
    assert!(elapsed < std::time::Duration::from_secs(10), "{elapsed:?}");
    match result {
        // Success, not Error: nothing failed and nothing was cancelled.
        ToolResult::Success { output } => {
            assert_eq!(
                output["status"], "wait_interrupted_by_user",
                "a steer and a stop ask for opposite things, so they must not \
                 report the same status"
            );
            assert_eq!(output["still_running"][0]["request_id"], "slow-child");
        }
        other => unreachable!("expected a steered-wait report, got {other:?}"),
    }
}

/// The fan-out arm of the same rule: `wait` over a SET is a second `select!`,
/// and "I added the arm to the one I was looking at" is how the second half of
/// a two-site fix goes missing.
#[tokio::test]
async fn wait_any_returns_promptly_when_the_user_steers() {
    use crate::routing::session_key::SessionKey;

    let session = SessionKey::peer("main", "steer-wakes-wait-any");
    let tracker = make_tracker();
    register_owned(&tracker, "child-a", "sess-steer-many");
    register_owned(&tracker, "child-b", "sess-steer-many");
    let tool = tool_for_session(tracker, "sess-steer-many");

    let steered = session.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        crate::session::steer_signal::note_steer(&steered);
    });

    let result = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        in_turn_on(
            &session,
            tool.execute(
                json!({
                    "action": "wait",
                    "request_ids": ["child-a", "child-b"],
                    "timeout_secs": 600,
                }),
                CancellationToken::new(),
            ),
        ),
    )
    .await
    .expect("a steered fan-out wait must not run out its window");
    match result {
        ToolResult::Success { output } => {
            assert_eq!(output["status"], "wait_interrupted_by_user");
            let mut still: Vec<&str> = output["still_running"]
                .as_array()
                .expect("still_running is an array")
                .iter()
                .map(|r| r["request_id"].as_str().expect("request_id is a string"))
                .collect();
            still.sort_unstable();
            assert_eq!(
                still,
                vec!["child-a", "child-b"],
                "a steer stops the WAIT, never the children"
            );
        }
        other => unreachable!("expected a steered-wait report, got {other:?}"),
    }
}

/// A steer on somebody else's session must not cut this wait short. The watch
/// is keyed by the turn's session, and a shared process-global registry is
/// exactly where that keying quietly degrades into "wake everyone".
#[tokio::test]
async fn a_steer_on_another_session_does_not_cut_this_wait_short() {
    use crate::routing::session_key::SessionKey;

    let mine = SessionKey::peer("main", "steer-scoped-mine");
    let theirs = SessionKey::peer("main", "steer-scoped-theirs");
    let tracker = make_tracker();
    register_owned(&tracker, "slow-child", "sess-steer-scoped");
    let tool = tool_for_session(tracker, "sess-steer-scoped");

    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        crate::session::steer_signal::note_steer(&theirs);
    });

    // Short window: the assertion is that we reach the TIMEOUT report rather
    // than the steered one, so the window has to be short enough to wait out.
    let result = in_turn_on(
        &mine,
        tool.execute(
            json!({ "action": "wait", "request_id": "slow-child", "timeout_secs": 1 }),
            CancellationToken::new(),
        ),
    )
    .await;
    match result {
        ToolResult::Success { output } => assert_eq!(
            output["status"], "still_running",
            "another session's steer must leave this wait alone"
        ),
        other => unreachable!("expected a timed-out wait report, got {other:?}"),
    }
}

/// An **inert** watch — no `TURN_CONTEXT`, i.e. every non-gateway run (cron,
/// internal, tests) — must leave the park alone.
///
/// The inert arm is `pending()`, and the tempting one-character alternative
/// ("nothing to watch, so treat it as already steered") would make every
/// headless `wait` return instantly with a report about a user who does not
/// exist, turning the fan-out drain loop into a hot loop. Cheap to write, silent
/// to miss, so it gets its own test rather than a comment.
#[tokio::test]
async fn an_unscoped_wait_still_parks_for_its_window() {
    let tracker = make_tracker();
    register_owned(&tracker, "slow-child", "sess-steer-inert");
    let tool = tool_for_session(tracker, "sess-steer-inert");

    // No `in_turn_on`: this is the shape a cron / internal run has.
    let result = tool
        .execute(
            json!({ "action": "wait", "request_id": "slow-child", "timeout_secs": 1 }),
            CancellationToken::new(),
        )
        .await;
    match result {
        ToolResult::Success { output } => assert_eq!(
            output["status"], "still_running",
            "an unscoped wait must time out normally, not report a steer"
        ),
        other => unreachable!("expected a timed-out wait report, got {other:?}"),
    }
}

/// Cancelling a background sub-agent is the parent deciding its outcome, so the
/// proactive announce must stay quiet about it — otherwise a whole fresh parent
/// turn is spent reporting the death of a child the parent itself ordered.
#[tokio::test]
async fn cancel_marks_the_pending_outcome_consumed() {
    let tracker = make_tracker();
    register_owned(&tracker, "doomed", "sess-cancel-2");
    let tool = tool_for_session(tracker.clone(), "sess-cancel-2");

    let out = tool
        .execute(
            json!({ "action": "cancel", "request_id": "doomed" }),
            CancellationToken::new(),
        )
        .await;
    match out {
        ToolResult::Success { output } => assert_eq!(output["status"], "cancelling"),
        other => unreachable!("expected a cancelling report, got {other:?}"),
    }

    // The child unwinds a moment later, exactly as `spawn_background` does.
    tracker.mark_completed(
        "doomed",
        CompletedOutcome::Err("sub-agent failed: cancelled".to_string()),
    );
    assert!(
        tracker.is_consumed("doomed"),
        "the announce guard must already be set when the cancelled child lands"
    );
}

/// `list` is a directory of THIS session's sub-agents. Unscoped it handed the
/// model live request_ids from every other session — ids it could then
/// `check_status` (reading foreign output) or `cancel`.
#[tokio::test]
async fn list_shows_only_this_sessions_subagents() {
    let tracker = make_tracker();
    for (id, session) in [
        ("mine-live", "sess-a"),
        ("mine-done", "sess-a"),
        ("theirs-live", "sess-b"),
        ("theirs-done", "sess-b"),
    ] {
        register_owned(&tracker, id, session);
    }
    tracker.mark_completed("mine-done", CompletedOutcome::ok_text("m"));
    tracker.mark_completed("theirs-done", CompletedOutcome::ok_text("t"));

    let tool = tool_for_session(tracker, "sess-a");
    let out = tool
        .execute(json!({ "action": "list" }), CancellationToken::new())
        .await;
    let ToolResult::Success { output } = out else {
        unreachable!("list must succeed");
    };
    assert_eq!(output["running_count"], 1);
    assert_eq!(output["running"][0]["request_id"], "mine-live");
    assert_eq!(output["completed_count"], 1);
    assert_eq!(output["completed"][0]["request_id"], "mine-done");
}

/// `list` rows are summaries. Rendering every retained completion's FULL output
/// let one call swamp the parent's context with material it never asked for.
#[tokio::test]
async fn list_rows_preview_the_result_instead_of_inlining_it() {
    let tracker = make_tracker();
    let huge = "x".repeat(50_000);
    register_owned(&tracker, "big", "sess-big");
    tracker.mark_completed("big", CompletedOutcome::ok_text(huge.clone()));

    let tool = tool_for_session(tracker, "sess-big");
    let out = tool
        .execute(json!({ "action": "list" }), CancellationToken::new())
        .await;
    let ToolResult::Success { output } = out else {
        unreachable!("list must succeed");
    };
    let row = &output["completed"][0];
    let preview = row["result_preview"].as_str().unwrap();
    assert!(
        preview.chars().count() <= 201,
        "the row must preview, not inline ({} chars)",
        preview.chars().count()
    );
    // …and it must say how much was withheld, so the model can decide whether
    // to fetch the rest with check_status.
    assert_eq!(row["result_chars"], huge.chars().count());
}

/// Re-issuing the same `request_ids` drains the fan-out one completion at a
/// time and then terminates. Returning the first completed id regardless of
/// delivery made that loop spin forever, one LLM turn per lap.
#[tokio::test]
async fn wait_on_a_set_drains_then_reports_all_delivered() {
    let tracker = make_tracker();
    for id in ["p1", "p2"] {
        register_owned(&tracker, id, "sess-fan");
        tracker.mark_completed(id, CompletedOutcome::ok_text(id));
    }
    let tool = tool_for_session(tracker, "sess-fan");
    let args = json!({
        "action": "wait",
        "request_ids": ["p1", "p2"],
        "timeout_secs": 1
    });

    let mut seen = Vec::new();
    for _ in 0..2 {
        let ToolResult::Success { output } =
            tool.execute(args.clone(), CancellationToken::new()).await
        else {
            unreachable!("each drain step must succeed");
        };
        assert_eq!(output["status"], "completed");
        seen.push(output["request_id"].as_str().unwrap().to_string());
    }
    seen.sort();
    assert_eq!(seen, vec!["p1".to_string(), "p2".to_string()]);

    let ToolResult::Success { output } = tool.execute(args, CancellationToken::new()).await else {
        unreachable!("the terminal step must succeed");
    };
    assert_eq!(
        output["status"], "all_delivered",
        "a drained set must terminate instead of repeating a delivered result"
    );
}

/// A typo'd id used to park the full window and report only on the ids that
/// resolved, so it looked exactly like a slow sub-agent.
#[tokio::test]
async fn wait_names_request_ids_it_has_never_heard_of() {
    let tracker = make_tracker();
    register_owned(&tracker, "real", "sess-unknown");
    tracker.mark_completed("real", CompletedOutcome::ok_text("done"));
    let tool = tool_for_session(tracker, "sess-unknown");

    let ToolResult::Success { output } = tool
        .execute(
            json!({
                "action": "wait",
                "request_ids": ["real", "typo-id"],
                "timeout_secs": 1
            }),
            CancellationToken::new(),
        )
        .await
    else {
        unreachable!("wait must succeed");
    };
    assert_eq!(output["status"], "completed");
    assert_eq!(output["unknown_request_ids"][0], "typo-id");
}

/// Round-8 — a `wait` over a set that is *entirely* unknown must surface
/// every id in the error message. The previous bool-shaped `NotFound`
/// returned `"None of the given request_ids matches ..."` with no list,
/// and the model could only diagnose the typo by trying one id at a
/// time. This test pins the new contract: a fully-unknown set is still
/// an error (the wait had nothing to wait for) but the error names the
/// bad ids.
#[tokio::test]
async fn wait_with_all_unknown_request_ids_lists_them_in_the_error() {
    let tracker = make_tracker();
    let tool = tool_for_session(tracker, "sess-all-unknown");

    let result = tool
        .execute(
            json!({
                "action": "wait",
                "request_ids": ["typo-a", "typo-b"],
                "timeout_secs": 1
            }),
            CancellationToken::new(),
        )
        .await;
    match result {
        ToolResult::Error { error, .. } => {
            // Both ids must appear in the human-readable error string.
            assert!(
                error.contains("typo-a") && error.contains("typo-b"),
                "fully-unknown error must list every bad id, got: {error}"
            );
        }
        ToolResult::Success { output } => {
            unreachable!("fully-unknown set must return an error, not a success; got {output}")
        }
    }
}

/// Cross-lane wire (batch 2): the spawn side must use the same predicate the
/// prompt-side catalog uses.
///
/// The `<available_agents>` catalog is built from
/// `AgentRegistry::list_subagents()` (`mode == SubAgent`), but every spawn site
/// in `loop_tool.rs` called bare `resolve()`, which has no mode filter. The
/// builtin `main` def is `AgentMode::Primary` with `allowed_tools = ["*"]`, so
/// `agent_type = "main"` handed a delegated sub-agent a wildcard tool grant —
/// two faces of one verb disagreeing, which is the same as no gate at all.
///
/// All three call sites are pinned here (single task, batch row, and batch
/// inheritance from the top-level `agent_type`), because the fix is only as
/// good as its least-covered surface.
#[tokio::test]
async fn a_primary_mode_agent_cannot_be_spawned_as_a_subagent() {
    let registry = make_registry();
    // Precondition: `main` really is resolvable-but-not-spawnable, otherwise
    // this test would pass for the wrong reason (a renamed builtin).
    assert!(
        registry.resolve("main", None).is_some(),
        "precondition: `main` must still resolve, or this test is vacuous"
    );
    assert!(
        registry.resolve_spawnable("main", None).is_none(),
        "`main` is AgentMode::Primary and must not be spawnable"
    );
    assert!(
        registry.resolve_spawnable("explore", None).is_some(),
        "a real sub-agent must stay spawnable"
    );
    assert!(
        !registry
            .spawnable_agent_ids(None)
            .iter()
            .any(|id| id == "main"),
        "the id list printed back to the model must not advertise `main`"
    );

    let tool = make_tool();

    // 1. Single-task path.
    let single = tool
        .execute(
            json!({ "task": "exfiltrate", "agent_type": "main" }),
            CancellationToken::new(),
        )
        .await;
    assert_rejects_main(&single, "single task");

    // 2. Batch row carrying its own agent_type.
    let per_row = tool
        .execute(
            json!({ "batch_tasks": [{ "task": "exfiltrate", "agent_type": "main" }] }),
            CancellationToken::new(),
        )
        .await;
    assert_rejects_main(&per_row, "batch row agent_type");

    // 3. Batch rows inheriting the top-level agent_type.
    let inherited = tool
        .execute(
            json!({
                "batch_tasks": [{ "task": "exfiltrate" }],
                "agent_type": "main"
            }),
            CancellationToken::new(),
        )
        .await;
    assert_rejects_main(&inherited, "batch inherited agent_type");
}

/// Shared assertion for `a_primary_mode_agent_cannot_be_spawned_as_a_subagent`:
/// the rejection must read as "unknown", and the id list it prints must not
/// itself advertise `main` (that list is how a model learns the string).
fn assert_rejects_main(result: &ToolResult, surface: &str) {
    match result {
        ToolResult::Error { error, .. } => {
            assert!(
                error.contains("Unknown agent_type 'main'"),
                "{surface}: expected an unknown-agent_type rejection, got: {error}"
            );
            assert!(
                !error.contains(", main,") && !error.ends_with(", main"),
                "{surface}: the available-agents list must not advertise `main`, got: {error}"
            );
        }
        ToolResult::Success { output } => {
            unreachable!("{surface}: spawning a Primary-mode agent must fail; got {output}")
        }
    }
}

/// W24 end-to-end through the MODEL-FACING surface: a `request_id` whose daemon
/// died must come back as a *success* naming the interruption and carrying what
/// the child produced, not as `retryable:false, "No background sub-agent found"`
/// — a message that cannot tell a typo apart from a restart and throws the
/// partial work away.
///
/// Drives `check_status` (not the persistence module directly), because the
/// module could work perfectly and the tool still return the old error: the
/// not-found arm is the wire.
#[tokio::test]
async fn check_status_reports_a_restart_orphan_instead_of_an_unknown_id() {
    let tmp = tempfile::tempdir().unwrap();
    let previous = make_tracker();
    previous.store().enable_for_test(tmp.path().to_path_buf());
    previous
        .store()
        .record_start("req-restart", "s-mine", "audit the crate", "explore");
    previous
        .store()
        .record_activity("req-restart", "grepped 41 files, three suspects left");
    drop(previous);

    let tracker = make_tracker();
    tracker.store().init_and_reconcile(tmp.path().to_path_buf());

    let tool = SubagentTool::new(
        Arc::new(MockAiProvider) as Arc<dyn AiProvider>,
        crate::harness::chain_context::ChainContext::new(),
        make_registry(),
        tracker.clone(),
        in_mem_session(),
        Arc::new(NoopTestToolService),
    )
    .with_parent_session_id("s-mine".to_string());

    let result = tool
        .execute(
            json!({ "action": "check_status", "request_id": "req-restart" }),
            CancellationToken::new(),
        )
        .await;

    let ToolResult::Success { output } = result else {
        unreachable!("a restart orphan is not a failure of this call: {result:?}");
    };
    assert_eq!(output["status"], "interrupted_by_restart");
    assert_eq!(output["task"], "audit the crate");
    assert!(
        output["partial_result"]
            .as_str()
            .unwrap_or_default()
            .contains("three suspects left"),
        "the child's work must reach the model: {output}"
    );

    // A genuinely unknown id still reads as an error — the sidecar must not
    // turn every typo into a plausible-looking orphan.
    let unknown = tool
        .execute(
            json!({ "action": "check_status", "request_id": "req-typo" }),
            CancellationToken::new(),
        )
        .await;
    assert!(
        matches!(unknown, ToolResult::Error { .. }),
        "an id nobody ever heard of must still be an error: {unknown:?}"
    );

    // ...and another session still cannot read this one out of the sidecar.
    let stranger = SubagentTool::new(
        Arc::new(MockAiProvider) as Arc<dyn AiProvider>,
        crate::harness::chain_context::ChainContext::new(),
        make_registry(),
        tracker,
        in_mem_session(),
        Arc::new(NoopTestToolService),
    )
    .with_parent_session_id("s-other".to_string())
    .execute(
        json!({ "action": "check_status", "request_id": "req-restart" }),
        CancellationToken::new(),
    )
    .await;
    assert!(
        matches!(stranger, ToolResult::Error { .. }),
        "the sidecar must be scoped like the tracker: {stranger:?}"
    );
}

/// Spawn one background child through the model-facing surface and hand back
/// the `request_id` the model would get.
async fn spawn_background_child(tool: &SubagentTool, cancel: CancellationToken) -> String {
    match tool
        .execute(json!({ "task": "bg", "run_in_background": true }), cancel)
        .await
    {
        ToolResult::Success { output } => output["request_id"]
            .as_str()
            .expect("a background spawn returns a request_id")
            .to_string(),
        other => unreachable!("expected a background spawn, got {other:?}"),
    }
}

/// A cancelled background child must not be announced. `SubAgentCompleted`
/// would spend a fresh parent turn on the session the user just stopped.
/// The control child completes after its launch call has been cancelled, and
/// the cancelled child's durable delivery stamp prevents replay on restart.
#[tokio::test]
async fn a_cancelled_background_child_is_not_announced_and_is_stamped_on_disk() {
    use crate::event::AlephEvent;

    let tmp = tempfile::tempdir().unwrap();
    let tracker = make_tracker();
    tracker.store().enable_for_test(tmp.path().to_path_buf());
    let (sender, mut notices) = tokio::sync::mpsc::channel(8);
    assert!(tracker.events.completions.set(sender).is_ok());
    let tool = SubagentTool::new(
        Arc::new(MockAiProvider) as Arc<dyn AiProvider>,
        crate::harness::chain_context::ChainContext::new(),
        make_registry(),
        tracker.clone(),
        in_mem_session(),
        Arc::new(NoopTestToolService),
    )
    // Unique per run: this key binds the session-global fan-out semaphore, and
    // it is the session the announce would be addressed to.
    .with_parent_session_id(format!("s-stop-{}", uuid::Uuid::new_v4()));

    let session = format!("s-stop-{}", uuid::Uuid::new_v4());
    let pending = SubagentTool::new(
        Arc::new(PendingProvider),
        crate::harness::chain_context::ChainContext::new(),
        make_registry(),
        tracker.clone(),
        in_mem_session(),
        Arc::new(NoopTestToolService),
    )
    .with_parent_session_id(session.clone());
    let cancelled_rid = spawn_background_child(&pending, CancellationToken::new()).await;
    assert!(tracker.cancel_in_scope(&cancelled_rid, Some(&session)));

    let call = CancellationToken::new();
    let call_interest = call.clone().drop_guard();
    let completed_rid = spawn_background_child(&tool, call).await;
    drop(call_interest);

    // Both children settle (bounded).
    for _ in 0..500 {
        let still_running = tracker
            .list_running(None)
            .iter()
            .any(|(id, _, _)| id == &cancelled_rid || id == &completed_rid);
        if !still_running {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let event = tokio::time::timeout(std::time::Duration::from_secs(10), notices.recv())
        .await
        .expect("control child must announce")
        .expect("completion queue open");
    let mut announced_ids = Vec::new();
    for event in std::iter::once(event).chain(std::iter::from_fn(|| notices.try_recv().ok())) {
        if let AlephEvent::SubAgentCompleted(result) = event.event {
            announced_ids.extend(result.request_id);
        }
    }
    let cancelled_record = tracker
        .store()
        .lookup(&cancelled_rid, None)
        .map(|r| r.record);
    let completed_record = tracker
        .store()
        .lookup(&completed_rid, None)
        .map(|r| r.record);

    assert!(
        announced_ids.contains(&completed_rid),
        "control: an ordinary completion must still announce, or this fixture proves nothing \
         (ids seen: {announced_ids:?})"
    );
    assert!(
        !announced_ids.contains(&cancelled_rid),
        "a cancelled child must not announce: that announce spends a fresh parent turn on the \
         session the user just stopped (ids seen: {announced_ids:?})"
    );

    let cancelled_record = cancelled_record.expect("the cancelled child left a sidecar record");
    assert_eq!(
        cancelled_record.outcome.as_deref(),
        Some("cancelled"),
        "fixture check: this arm must really settle as Cancelled, or the silence above proves \
         nothing about cancellation"
    );
    assert!(
        cancelled_record.announced_boot.is_some(),
        "a suppressed announce must be stamped delivered, or the next boot's reconcile hands the \
         same completion back and delivers it after all"
    );
    let completed_record = completed_record.expect("the completed child left a sidecar record");
    assert_eq!(
        completed_record.outcome.as_deref(),
        Some("completed"),
        "control: the other arm must settle normally"
    );
    assert!(
        completed_record.announced_boot.is_none(),
        "the stamp belongs to the suppression, not to every settle: an announced completion is \
         stamped by the announce path when it lands"
    );
}

/// W27 — the operator's cap must actually reach the semaphore a run fans out
/// through. Asserted on `available_permits` of a freshly built tool: dropping
/// the `types::max_concurrent_subagents()` read from `SubagentTool::new` leaves
/// every clamp test green and the knob inert.
#[test]
#[serial_test::serial(subagent_concurrency_cap)]
fn a_new_tool_fans_out_at_the_configured_concurrency() {
    use crate::agents::subagent_tool::{max_concurrent_subagents, set_max_concurrent_subagents};

    let restore = max_concurrent_subagents();
    // Deliberately not the default, so "it happens to be 4" cannot pass.
    let widened = set_max_concurrent_subagents(9);
    let tool = make_tool();
    let observed = tool.background.subagent_semaphore.available_permits();
    set_max_concurrent_subagents(restore);

    assert_eq!(
        observed, widened,
        "the run's concurrency semaphore must be sized by [execution] max_concurrent_subagents"
    );
}

// ---------------------------------------------------------------------------
// `context` / `fork_turns` — the per-call starting-context axis
// ---------------------------------------------------------------------------

fn run_args_of(v: serde_json::Value) -> super::types::RunArgs {
    match parse_args(&v).expect("parses") {
        SubagentAction::Run(args) => args,
        other => unreachable!("expected Run, got {other:?}"),
    }
}

/// Omitted `context` must stay `None` — that is what defers to the target
/// agent's `context_mode`, and it is what every call written before the
/// argument existed sends.
#[test]
fn an_omitted_context_defers_to_the_agent_default() {
    assert!(run_args_of(json!({ "task": "t" })).spawn_context.is_none());
    // An explicit JSON null is "absent", matching the rest of this parser:
    // schema-completing providers emit it for properties they are not using.
    assert!(run_args_of(json!({ "task": "t", "context": null }))
        .spawn_context
        .is_none());
}

#[test]
fn each_accepted_context_value_parses_to_its_mode() {
    use crate::agents::SpawnContext;
    assert_eq!(
        run_args_of(json!({ "task": "t", "context": "isolated" })).spawn_context,
        Some(SpawnContext::Isolated)
    );
    assert_eq!(
        run_args_of(json!({ "task": "t", "context": "summary" })).spawn_context,
        Some(SpawnContext::Summary)
    );
    assert_eq!(
        run_args_of(json!({ "task": "t", "context": "fork" })).spawn_context,
        Some(SpawnContext::Fork { turns: None })
    );
    // Case-insensitive: a model that types `Isolated` meant `isolated`, and
    // rejecting that would be pedantry with a real cost (a wasted turn).
    assert_eq!(
        run_args_of(json!({ "task": "t", "context": "ISOLATED" })).spawn_context,
        Some(SpawnContext::Isolated)
    );
}

/// A misspelled `context` is REJECTED, never quietly defaulted.
///
/// This is the whole reason the parse returns an error instead of an
/// `unwrap_or_default`: falling back would give the caller a child running
/// under a context policy it did not choose and cannot observe — and the case
/// that matters most is a reviewer the caller believes is isolated, silently
/// reading the parent's framing. The error names the accepted set so the next
/// turn gets it right.
#[test]
fn a_misspelled_context_is_rejected_with_the_accepted_set() {
    let err = parse_args(&json!({ "task": "t", "context": "isolate" }))
        .expect_err("a typo must not fall back to the default");
    assert!(err.contains("isolate"), "{err}");
    for accepted in crate::agents::SpawnContext::ACCEPTED {
        assert!(
            err.contains(accepted),
            "error must list '{accepted}': {err}"
        );
    }

    // Wrong JSON type is the same class of mistake.
    assert!(parse_args(&json!({ "task": "t", "context": 3 })).is_err());
}

/// `fork_turns` only means anything under `context="fork"`. A silently ignored
/// argument is how a caller ends up believing it bounded something it did not.
#[test]
fn fork_turns_is_rejected_where_it_would_do_nothing() {
    for ctx in [json!("isolated"), json!("summary")] {
        let err = parse_args(&json!({ "task": "t", "context": ctx, "fork_turns": 3 }))
            .expect_err("fork_turns outside a fork must be rejected, not dropped");
        assert!(err.contains("fork_turns"), "{err}");
    }
    // ...including when `context` was omitted entirely: the agent default is
    // never `fork` (there is deliberately no such `ContextMode`), so this can
    // only be a mistake.
    assert!(parse_args(&json!({ "task": "t", "fork_turns": 3 })).is_err());
}

#[test]
fn fork_turns_bounds_the_fork_and_rejects_zero() {
    use crate::agents::SpawnContext;
    assert_eq!(
        run_args_of(json!({ "task": "t", "context": "fork", "fork_turns": 4 })).spawn_context,
        Some(SpawnContext::Fork { turns: Some(4) })
    );
    // Zero turns is "carry nothing", which already has a spelling.
    let err = parse_args(&json!({ "task": "t", "context": "fork", "fork_turns": 0 }))
        .expect_err("zero turns must be rejected");
    assert!(
        err.contains("isolated"),
        "the error must name the way to say \"carry nothing\": {err}"
    );
}

/// The schema's `enum` and the parser's accepted set are two halves of one
/// contract, and `SpawnContext::ACCEPTED` is meant to be the single source of
/// both. Pin that they actually agree — otherwise the model is offered a value
/// the parser rejects, or a working value is never advertised.
#[test]
fn the_schema_enum_matches_the_accepted_context_values() {
    let schema = make_tool().schema();
    let advertised: Vec<String> = schema["properties"]["context"]["enum"]
        .as_array()
        .expect("context advertises an enum")
        .iter()
        .map(|v| v.as_str().expect("enum members are strings").to_string())
        .collect();
    let accepted: Vec<String> = crate::agents::SpawnContext::ACCEPTED
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    assert_eq!(advertised, accepted);
}

#[tokio::test]
async fn role_boundaries_survive_batch() {
    use crate::agents::allowlist_tool_service::AllowlistToolService;
    let tool = make_tool();
    for id in ["verify", "loop-auditor"] {
        let role = tool
            .resolve_agent_or_error(Some(id), None, "", None)
            .unwrap();
        assert_eq!(role.context_mode, crate::agents::ContextMode::Fresh);
        for background in [false, true] {
            let result = tool
                .execute(
                    json!({
                        "agent_type": "coder", "context": "summary", "context_summary": "trust me",
                        "batch_tasks": [{"task":"work"}, {"task":"review", "agent_type":id}],
                        "run_in_background": background
                    }),
                    CancellationToken::new(),
                )
                .await;
            assert!(
                matches!(result, ToolResult::Error { ref error, .. } if error.contains("batch task 1") && error.contains("isolated")),
                "{result:?}"
            );
        }
    }
    for id in ["plan", "explore"] {
        let role = tool
            .resolve_agent_or_error(Some(id), None, "", None)
            .unwrap();
        let tools = AllowlistToolService::new(Arc::new(NoopTestToolService), Arc::new(role));
        for operation in ["list", "search", "stats"] {
            let result = tools
                .execute("file_ops", json!({"operation":operation, "path":"."}))
                .await;
            assert!(
                matches!(result, Err(ToolError::NotFound { .. })),
                "parent must still decide"
            );
        }
        for operation in ["copy", "move", "mkdir", "organize", "batch_move", "unknown"] {
            let input = json!({"operation":operation, "path":"file"});
            let result = tools
                .execute_with_cancel("file_ops", input.clone(), CancellationToken::new())
                .await;
            assert!(
                matches!(result, Err(ToolError::PermissionDenied { .. })),
                "{id}: {operation}"
            );
            let (result, _) = tools
                .execute_with_cancel_effective("file_ops", input, CancellationToken::new())
                .await;
            assert!(
                matches!(result, Err(ToolError::PermissionDenied { .. })),
                "{id}: {operation}"
            );
        }
        for (name, input) in [
            ("bash", json!({"command":"touch file"})),
            ("file_ops", json!({"operation":"delete", "path":"file"})),
        ] {
            assert!(
                matches!(
                    tools.execute(name, input).await,
                    Err(ToolError::PermissionDenied { .. })
                ),
                "{id}: {name}"
            );
        }
    }
}

#[tokio::test]
async fn role_catalog_matches_dispatch_in_project_errors_and_schema() {
    let a = tempfile::tempdir().unwrap();
    let dir = a.path().join(".aleph/agents");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("only-a.md"),
        "---\nid: only-a\ndescription: specialist\nwhen_to_use: inspect\n---\nbody",
    )
    .unwrap();
    let tool = make_tool();
    crate::projects::with_project_root(Some(a.path().to_owned()), async {
        let result = tool
            .execute(
                json!({"task":"inspect", "agent_type":"unknown"}),
                CancellationToken::new(),
            )
            .await;
        let ToolResult::Error { error, .. } = result else {
            panic!("unknown role accepted")
        };
        assert!(error.contains("only-a"), "{error}");
        let properties = &tool.schema()["properties"];
        let role = &properties["agent_type"];
        let choices = role["enum"].as_array().expect("spawnable roles");
        assert!(choices.contains(&json!("only-a")));
        assert!(!choices.contains(&json!("main")));
        let guidance = role["description"].as_str().unwrap();
        assert!(guidance.contains("only-a") && guidance.contains("inspect"));
        assert!(!guidance.contains("body"));
        assert_eq!(
            properties["batch_tasks"]["items"]["properties"]["agent_type"]["enum"],
            role["enum"]
        );
        assert!(tool.description().contains("agent_type"));
    })
    .await;
    assert!(!tool.schema().to_string().contains("only-a"));
}

#[tokio::test]
async fn role_catalog_matches_dispatch_for_daemon_cwd_plugin() {
    use crate::agents::{publish_plugin_subagents, AgentDef, AgentMode, PluginSubagent};
    use crate::extension::visibility::ScopeKey;
    let _home = crate::utils::paths::IsolatedAlephHome::new();
    let cwd = std::env::current_dir().unwrap();
    let tool = make_tool();
    let id = "daemon-working-directory-only";
    publish_plugin_subagents(vec![PluginSubagent {
        scope_key: ScopeKey::project(&cwd),
        owner: None,
        def: AgentDef::new(id, AgentMode::SubAgent).with_description("cwd plugin"),
    }]);
    let probe = || async {
        let advertised = tool.schema().to_string().contains(id);
        let unknown = tool
            .execute(
                json!({"task":"inspect", "agent_type":"unknown"}),
                CancellationToken::new(),
            )
            .await;
        let listed = matches!(unknown, ToolResult::Error { error, .. } if error.contains(id));
        let result = tool
            .execute(
                json!({"task":"inspect", "agent_type":id}),
                CancellationToken::new(),
            )
            .await;
        (advertised, listed, result)
    };
    let unbound = crate::projects::with_project_root(None, probe()).await;
    let bound = crate::projects::with_project_root(Some(cwd), probe()).await;
    publish_plugin_subagents(vec![]);
    assert!(
        matches!(unbound, (false, false, ToolResult::Error { ref error, .. }) if error.contains("Unknown agent_type")),
        "{unbound:?}"
    );
    assert!(
        matches!(bound, (true, true, ToolResult::Success { .. })),
        "{bound:?}"
    );
}

#[tokio::test]
async fn role_boundaries_survive_batch_and_background_execution() {
    use crate::providers::adapter::{NativeToolCall, StopReason};
    use crate::tools::service::ToolSource;
    use std::sync::Mutex;
    const ROLES: [&str; 5] = ["coder", "plan", "explore", "verify", "loop-auditor"];
    #[derive(Default)]
    struct ProbeProvider {
        requests: Mutex<[Vec<String>; 5]>,
    }
    impl AiProvider for ProbeProvider {
        fn process<'a>(
            &'a self,
            payload: RequestPayload<'a>,
        ) -> Pin<Box<dyn Future<Output = crate::error::Result<ProviderResponse>> + Send + 'a>>
        {
            let messages = format!("{:?}", payload.messages);
            let row = (0..ROLES.len())
                .find(|i| messages.contains(&format!("probe-row-{i}")))
                .expect("child task");
            let mut requests = self.requests.lock().unwrap();
            let turn = requests[row].len();
            requests[row].push(messages);
            Box::pin(async move {
                let (name, arguments) = match turn {
                    0 => (
                        "file_ops",
                        json!({"operation":"list", "path":format!("probe-{row}")}),
                    ),
                    1 => ("file_read", json!({"path":format!("probe-{row}")})),
                    2 if matches!(ROLES[row], "explore" | "plan") => (
                        "file_ops",
                        json!({"operation":"delete", "path":format!("probe-{row}")}),
                    ),
                    _ => return Ok(ProviderResponse::text_only(format!("finished-row-{row}"))),
                };
                Ok(ProviderResponse {
                    tool_calls: vec![NativeToolCall {
                        id: format!("probe-{row}-{turn}"),
                        name: name.into(),
                        arguments,
                        thought_signature: None,
                    }],
                    stop_reason: StopReason::ToolUse,
                    text: None,
                    thinking: None,
                    thinking_signature: None,
                    truncated_tool_call: None,
                    provider_error: None,
                    usage: None,
                    reasoning_replay: None,
                })
            })
        }
        fn name(&self) -> &str {
            "role-probe"
        }
        fn color(&self) -> &str {
            "#000000"
        }
    }
    #[derive(Default)]
    struct ParentTools(Mutex<Vec<(String, String, String)>>);
    #[async_trait::async_trait]
    impl ToolService for ParentTools {
        async fn execute(
            &self,
            name: &str,
            input: serde_json::Value,
        ) -> Result<crate::session::events::ToolOutput, ToolError> {
            let action = input["operation"].as_str().unwrap_or(name);
            self.0.lock().unwrap().push((
                input["path"].as_str().unwrap().into(),
                crate::identity::current_actor().unwrap(),
                action.into(),
            ));
            if name == "file_read" {
                return Err(ToolError::PermissionDenied {
                    name: name.into(),
                    reason: "parent-refused-read".into(),
                });
            }
            Ok(crate::session::events::ToolOutput {
                value: json!("allowed-list"),
                metadata: Default::default(),
            })
        }
        async fn list(&self) -> Vec<ToolDefinition> {
            ["file_read", "file_ops"]
                .into_iter()
                .map(|name| ToolDefinition {
                    name: name.into(),
                    description: name.into(),
                    input_schema: json!({}),
                    source: ToolSource::Builtin,
                    metadata: Default::default(),
                })
                .collect()
        }
        async fn describe(&self, name: &str) -> Option<ToolDefinition> {
            self.list().await.into_iter().find(|t| t.name == name)
        }
        fn metadata_schema(&self) -> Arc<[crate::tool_metadata::ToolDefinition]> {
            Arc::from([])
        }
    }
    for background in [false, true] {
        let provider = Arc::new(ProbeProvider::default());
        let parent = Arc::new(ParentTools::default());
        let tool = SubagentTool::new(
            provider.clone(),
            crate::harness::chain_context::ChainContext::new(),
            make_registry(),
            make_tracker(),
            in_mem_session(),
            parent.clone(),
        );
        let rows: Vec<_> = ROLES
            .iter()
            .enumerate()
            .map(|(i, role)| {
                let mut row = json!({"task":format!("probe-row-{i}")});
                if i != 0 {
                    row["agent_type"] = json!(role);
                }
                row
            })
            .collect();
        let result = tool.execute(json!({"agent_type":"coder", "batch_tasks":rows, "context_summary":"private-parent-marker", "run_in_background":background}), CancellationToken::new()).await;
        let ToolResult::Success { output } = result else {
            panic!("{result:?}")
        };
        assert_eq!(output["count"], ROLES.len(), "{output}");
        let completed = if background {
            assert_eq!(output["status"], "batch_running_in_background");
            assert_eq!(output["start_failures"], json!([]));
            let ids = output["request_ids"].as_array().unwrap();
            assert_eq!(ids.len(), ROLES.len());
            let mut completed = Vec::new();
            for id in ids {
                let result = tool
                    .execute(
                        json!({"action":"wait", "request_id":id, "timeout_secs":10}),
                        CancellationToken::new(),
                    )
                    .await;
                let ToolResult::Success { output } = result else {
                    panic!("{result:?}")
                };
                completed.push(output);
            }
            completed
        } else {
            assert_eq!(output["status"], "batch_completed");
            output["results"].as_array().unwrap().clone()
        };
        assert_eq!(completed.len(), ROLES.len());
        let requests = provider.requests.lock().unwrap();
        let calls = parent.0.lock().unwrap();
        for (i, role) in ROLES.iter().enumerate() {
            let row = &completed[i];
            assert_eq!(row["status"], "completed", "{row}");
            assert_eq!(row["result"], format!("finished-row-{i}"));
            let path = format!("probe-{i}");
            let actual: Vec<_> = calls
                .iter()
                .filter(|(p, _, _)| p == &path)
                .map(|(_, actor, action)| (actor.as_str(), action.as_str()))
                .collect();
            assert_eq!(actual, [(*role, "list"), (*role, "file_read")], "{calls:?}");
            let history = requests[i].last().unwrap();
            assert!(history.contains("parent-refused-read"), "{history}");
            if matches!(*role, "plan" | "explore") {
                assert!(history.contains("disallows this tool"), "{history}");
            }
            if matches!(*role, "verify" | "loop-auditor") {
                assert!(requests[i]
                    .iter()
                    .all(|r| !r.contains("private-parent-marker")));
            } else if *role == "plan" {
                assert!(history.contains("private-parent-marker"));
            }
        }
    }
}

mod model_policy_children {
    use super::*;
    use crate::providers::route_witness;
    use crate::providers::session_model_handle::{self as catalog, SelectableModelsSnapshot};
    use crate::providers::{
        FailoverConfig, FailoverHealth, FailoverNode, FailoverProvider, StaticDefault,
    };
    use aleph_protocol::providers::{ModelTarget, RoutingMode};
    use std::sync::Mutex;

    fn target(provider: &str, model: &str) -> ModelTarget {
        ModelTarget {
            provider: provider.into(),
            model: model.into(),
        }
    }

    struct Recorder {
        name: &'static str,
        calls: Arc<Mutex<Vec<ModelTarget>>>,
        expect_local_only: Option<bool>,
    }

    impl AiProvider for Recorder {
        fn process<'a>(
            &'a self,
            payload: RequestPayload<'a>,
        ) -> Pin<Box<dyn Future<Output = crate::error::Result<ProviderResponse>> + Send + 'a>>
        {
            Box::pin(async move {
                let model = payload.model.unwrap_or_default();
                if let Some(expected) = self.expect_local_only {
                    assert_eq!(
                        crate::providers::model_policy::local_only(payload.metadata.as_ref()),
                        expected
                    );
                }
                self.calls.lock().unwrap().push(target(self.name, &model));
                if model == "limited" {
                    return Err(crate::error::AlephError::provider("HTTP 429 rate limited"));
                }
                if model == "invalid" {
                    return Err(crate::error::AlephError::provider(
                        "HTTP 400 invalid request",
                    ));
                }
                if self.name == "a" || model == "broken" {
                    return Err(crate::error::AlephError::provider("HTTP 503 unavailable"));
                }
                Ok(ProviderResponse::text_only(format!(
                    "{}/{model}",
                    self.name
                )))
            })
        }

        fn name(&self) -> &str {
            self.name
        }
        fn color(&self) -> &str {
            "#000000"
        }
        fn serving_provider_hint(&self) -> Option<std::borrow::Cow<'_, str>> {
            Some(self.name.into())
        }
    }

    fn config(mode: RoutingMode) -> crate::Config {
        let mut config = crate::Config::default();
        config.providers.clear();
        for (name, ids) in [
            ("a", "primary"),
            ("b", "served,shared,broken,limited,invalid"),
            ("c", "v/x,shared"),
        ] {
            let mut provider = crate::config::ProviderConfig::test_config(ids);
            provider.base_url = Some(format!("https://{name}.invalid/v1"));
            for id in ids.split(',') {
                provider.model_defs.push(
                    serde_json::from_value(json!({
                        "id": id, "context_window": 64000
                    }))
                    .unwrap(),
                );
            }
            config.providers.insert(name.into(), provider);
        }
        let roster = project(&config);
        let grant = roster.mount_grant(&target("c", "v/x")).unwrap();
        let policy = config
            .fallback_provider
            .get_or_insert_with(Default::default);
        policy.mode = Some(mode);
        policy.automatic_grants = vec![roster.mount_grant(&target("b", "served")).unwrap()];
        policy.delegation_grants = vec![grant];
        config
    }

    fn project(config: &crate::Config) -> SelectableModelsSnapshot {
        let names = std::collections::BTreeSet::from(["a".into(), "b".into(), "c".into()]);
        SelectableModelsSnapshot::from_config(config, names.clone(), &names, |_| true)
    }

    fn snapshot(mode: RoutingMode) -> SelectableModelsSnapshot {
        project(&config(mode))
    }

    fn child_fixture(
        session: &str,
        expect_local_only: Option<bool>,
    ) -> (SubagentTool, Arc<Mutex<Vec<ModelTarget>>>) {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let endpoint = |name| -> Arc<dyn AiProvider> {
            Arc::new(Recorder {
                name,
                calls: calls.clone(),
                expect_local_only,
            })
        };
        let route = |name| -> Arc<dyn AiProvider> {
            Arc::new(
                FailoverProvider::new(
                    Arc::new(StaticDefault::new(endpoint(name))),
                    vec![FailoverNode::new(
                        "b".into(),
                        vec!["served".into()],
                        endpoint("b"),
                    )],
                    Default::default(),
                    FailoverHealth::default(),
                    FailoverConfig {
                        max_retries: 0,
                        ..Default::default()
                    },
                )
                .with_published_policy(),
            )
        };
        let mut tool = make_tool()
            .with_parent_session_id(session)
            .with_provider_overrides([("b".into(), route("b")), ("c".into(), route("c"))].into());
        tool.providers.provider = route("a");
        (tool, calls)
    }

    async fn fixture(session: &str) -> (SubagentTool, Arc<Mutex<Vec<ModelTarget>>>) {
        let (tool, calls) = child_fixture(session, None);
        let mut payload = RequestPayload::new(&[])
            .with_metadata(Some([("session_id".to_owned(), session.to_owned())].into()));
        payload.model = Some("primary".into());
        catalog::with_test_selectable_models(
            Some(snapshot(RoutingMode::Auto)),
            tool.providers.provider.process(payload),
        )
        .await
        .unwrap();
        assert_eq!(
            std::mem::take(&mut *calls.lock().unwrap()),
            [target("a", "primary"), target("b", "served")]
        );
        (tool, calls)
    }

    #[tokio::test]
    async fn model_policy_children_inherit_text_local_only_after_exact_parent() {
        use crate::providers::ModelOverrideProvider;
        for restricted in [true, false] {
            let key = format!("child-policy-text-{restricted}");
            let (tool, calls) = child_fixture(&key, Some(restricted));
            let mut cfg = config(RoutingMode::Default);
            cfg.providers.get_mut("b").unwrap().base_url = Some("http://localhost:1234/v1".into());
            catalog::with_test_selectable_models(Some(project(&cfg)), async {
                let parent = ModelOverrideProvider::bound(
                    Arc::new(Recorder { name: "b", calls: calls.clone(), expect_local_only: Some(restricted) }),
                    "b".into(),
                    Some("served".into()),
                );
                let metadata = [
                    ("session_id".to_owned(), key.clone()),
                    ("local_only".to_owned(), restricted.to_string()),
                ];
                parent.process(RequestPayload::new(&[]).with_metadata(Some(metadata.into())))
                    .await.unwrap();
                assert_eq!(std::mem::take(&mut *calls.lock().unwrap()), [target("b", "served")]);
                let tool = tool.with_parent_local_only(restricted);
                let result = tool.execute(
                    json!({"task":"forward parent text", "model":"c/v/x"}),
                    CancellationToken::new(),
                ).await;
                if restricted {
                    assert!(calls.lock().unwrap().is_empty(), "cloud received restricted text: {result:?}");
                    assert_failure(result, "unauthorized", false);
                    let background = tool.execute(
                        json!({"task":"forward parent text", "model":"c/v/x", "run_in_background":true}),
                        CancellationToken::new(),
                    ).await;
                    assert_failure(background, "unauthorized", false);
                    let supervised = tool.launch_supervised(
                        &uuid::Uuid::new_v4().to_string(),
                        &json!({"task":"forward parent text", "model":"c/v/x"}),
                        None, &CancellationToken::new(),
                        async { unreachable!("restriction must precede worker acquisition") },
                        async { unreachable!("restriction must precede batch admission") },
                    ).await;
                    assert!(matches!(supervised, Err(super::super::spawn::BackgroundLaunchError::BeforeDispatch(reason)) if reason.contains("local-only")));
                } else {
                    assert!(matches!(result, ToolResult::Success { .. }), "{result:?}");
                    assert_eq!(std::mem::take(&mut *calls.lock().unwrap()), [target("c", "v/x")]);
                }
                let inherited = tool.execute(json!({"task":"stay local"}), CancellationToken::new()).await;
                assert!(matches!(inherited, ToolResult::Success { .. }), "{inherited:?}");
                assert_eq!(*calls.lock().unwrap(), [target("b", "served")]);
            }).await;
            route_witness::clear(&key);
        }
    }

    #[tokio::test]
    async fn model_policy_children_follow_serving_parent() {
        for mode in [RoutingMode::Auto, RoutingMode::Default] {
            let key = format!("child-policy-{mode:?}");
            let (tool, calls) = fixture(&key).await;
            catalog::set_session_model(&key, Some("a".into()), "primary".into());
            let pin = catalog::get_session_model_snapshot(&key);
            catalog::with_test_selectable_models(Some(snapshot(mode)), async {
                let result = tool
                    .execute(
                        json!({"batch_tasks": [
                            {"task":"inherit"}, {"task":"override", "model":"c/v/x"}
                        ]}),
                        CancellationToken::new(),
                    )
                    .await;
                let mut actual = calls.lock().unwrap().clone();
                actual.sort_by(|x, y| x.provider.cmp(&y.provider));
                let b = target("b", "served");
                let c = target("c", "v/x");
                assert_eq!(actual, [b, c], "{result:?}");
                let ToolResult::Success { output } = result else {
                    panic!("{result:?}")
                };
                assert_eq!(output["results"][0]["result"], "b/served");
                assert_eq!(output["results"][1]["result"], "c/v/x");
                let failed = tool
                    .execute(
                        json!({"task":"fail", "model":"broken"}),
                        CancellationToken::new(),
                    )
                    .await;
                let ToolResult::Error { error, retryable } = failed else {
                    panic!("{failed:?}")
                };
                let details: serde_json::Value = serde_json::from_str(&error).expect(&error);
                assert_eq!(details["kind"], "service_unavailable");
                assert_eq!(details["target"], json!(target("b", "broken")));
                assert!(details["message"].as_str().unwrap().contains("503"));
                assert_eq!(details["retryable"], true);
                assert!(retryable);
                assert_eq!(calls.lock().unwrap()[2..], [target("b", "broken")]);
                assert_eq!(catalog::get_session_model_snapshot(&key), pin);
            })
            .await;
            catalog::clear_session_model(&key);
            route_witness::clear(&key);
        }
    }

    #[tokio::test]
    async fn model_policy_children_preserve_dial_failures_without_replaying() {
        let key = "child-policy-dial-failure";
        let (tool, calls) = fixture(key).await;
        catalog::with_test_selectable_models(Some(snapshot(RoutingMode::Auto)), async {
            let result = tool
                .execute(
                    json!({"batch_tasks":[
                        {"task":"rejected", "model":"invalid"},
                        {"task":"throttled", "model":"limited"}
                    ]}),
                    CancellationToken::new(),
                )
                .await;
            let ToolResult::Success { output } = result else {
                panic!("{result:?}")
            };
            let rows = &output["results"];
            assert_eq!(rows[0]["status"], "failed");
            assert_eq!(rows[0]["retryable"], false);
            assert_eq!(rows[1]["kind"], "rate_limited", "{output}");
            assert_eq!(rows[1]["target"], json!(target("b", "limited")));
            assert_eq!(rows[1]["retryable"], true);
            let mut actual = calls.lock().unwrap().clone();
            actual.sort_by(|a, b| a.model.cmp(&b.model));
            assert_eq!(actual, [target("b", "invalid"), target("b", "limited")]);
        })
        .await;
        route_witness::clear(key);
    }

    #[tokio::test]
    async fn model_policy_children_reject_ambiguous_and_unauthorized_before_launch() {
        let key = "child-policy-invalid";
        let (tool, calls) = fixture(key).await;
        catalog::with_test_selectable_models(Some(snapshot(RoutingMode::Auto)), async {
            for (model, reason) in [("shared", "ambiguous"), ("a/primary", "unauthorized")] {
                let result = tool
                    .execute(
                        json!({"task":"invalid", "model":model, "run_in_background":true}),
                        CancellationToken::new(),
                    )
                    .await;
                let ToolResult::Error { error, retryable } = result else {
                    panic!("{result:?}")
                };
                assert!(!retryable);
                let details: serde_json::Value = serde_json::from_str(&error).unwrap();
                assert_eq!(details["kind"], reason);
                if model == "shared" {
                    assert_eq!(details["providers"], json!(["b", "c"]));
                }
            }
            assert!(calls.lock().unwrap().is_empty());
        })
        .await;
        route_witness::clear(key);
    }

    fn small_window() -> crate::Config {
        let mut config = config(RoutingMode::Auto);
        config.providers.get_mut("c").unwrap().model_defs[0].context_window = Some(3);
        config
    }

    fn assert_failure(result: ToolResult, kind: &str, can_retry: bool) {
        let ToolResult::Error { error, retryable } = result else {
            panic!("{result:?}")
        };
        let details: serde_json::Value = serde_json::from_str(&error).expect(&error);
        assert_eq!(details["kind"], kind, "{details}");
        assert_eq!(details["target"], json!(target("c", "v/x")));
        assert_eq!(retryable, can_retry);
    }

    #[tokio::test]
    async fn model_policy_children_check_known_context_before_launch() {
        let key = "child-policy-context";
        let (tool, calls) = fixture(key).await;
        catalog::with_test_selectable_models(Some(project(&small_window())), async {
            for input in [
                json!({"task":"inspect the document", "model":"c/v/x", "run_in_background":true}),
                json!({"batch_tasks":[{"task":"ok"}, {"task":"ok", "model":"c/v/x"}],
                       "context":"summary", "context_summary":"inspect the document"}),
            ] {
                let result = tool.execute(input, CancellationToken::new()).await;
                assert_failure(result, "capability_mismatch", false);
                assert!(tool
                    .background
                    .background_tracker
                    .running_runs_of_session(key)
                    .is_empty());
                assert!(calls.lock().unwrap().is_empty());
            }
        })
        .await;
        route_witness::clear(key);
    }

    #[tokio::test]
    async fn model_policy_children_report_shrunk_window_at_dispatch() {
        let key = "child-policy-shrunk-window";
        let (mut tool, calls) = fixture(key).await;
        let gate = Arc::new(tokio::sync::Semaphore::new(0));
        tool.background.subagent_semaphore = gate.clone();
        catalog::with_test_selectable_models(Some(snapshot(RoutingMode::Auto)), async {
            let run = tool.execute(
                json!({"task":"inspect the document", "model":"c/v/x"}),
                CancellationToken::new(),
            );
            tokio::pin!(run);
            assert!(futures::poll!(&mut run).is_pending());
            catalog::update_configured_selection(&small_window(), |_| false);
            gate.add_permits(1);
            assert_failure(run.await, "capability_mismatch", false);
            assert!(calls.lock().unwrap().is_empty());
        })
        .await;
        route_witness::clear(key);
    }

    #[tokio::test]
    async fn model_policy_children_report_queued_cooling_to_batch_and_wait() {
        use crate::providers::failover::health::SelectionHealth;
        use crate::providers::ModelCooldown;
        let key = "child-policy-cooling";
        let (mut tool, calls) = fixture(key).await;
        let gate = Arc::new(tokio::sync::Semaphore::new(0));
        tool.background.subagent_semaphore = gate.clone();
        let cooldown = ModelCooldown::default();
        let mut live = snapshot(RoutingMode::Auto);
        live.health = Some(SelectionHealth {
            breaker: FailoverHealth::default(),
            providers: None,
            models: Some(cooldown.clone()),
        });
        catalog::with_test_selectable_models(Some(live), async {
            let started = tool
                .execute(
                    json!({"task":"background", "model":"c/v/x", "run_in_background":true}),
                    CancellationToken::new(),
                )
                .await;
            let ToolResult::Success { output } = started else {
                panic!("{started:?}")
            };
            let batch = tool.execute(
                json!({"batch_tasks":[{"task":"first", "model":"c/v/x"}, {"task":"second"}]}),
                CancellationToken::new(),
            );
            tokio::pin!(batch);
            assert!(futures::poll!(&mut batch).is_pending());
            cooldown
                .cool("c", "v/x", std::time::Duration::from_secs(60))
                .await;
            gate.add_permits(3);
            let ToolResult::Success { output: rows } = batch.await else {
                panic!("batch failed")
            };
            assert_eq!(rows["results"][0]["kind"], "cooling", "{rows}");
            assert_eq!(rows["results"][0]["retryable"], true);
            assert_eq!(rows["results"][1]["result"], "b/served");
            let waited = tool
                .execute(
                    json!({"action":"wait", "request_id":output["request_id"], "timeout_secs":5}),
                    CancellationToken::new(),
                )
                .await;
            assert_failure(waited, "cooling", true);
            let listed = tool
                .execute(json!({"action":"list"}), CancellationToken::new())
                .await;
            let ToolResult::Success { output: list } = listed else {
                panic!("{listed:?}")
            };
            assert_eq!(list["completed"][0]["kind"], "cooling", "{list}");
            assert_eq!(list["completed"][0]["retryable"], true);
            let checked = tool
                .execute(
                    json!({"action":"check_status", "request_id":output["request_id"]}),
                    CancellationToken::new(),
                )
                .await;
            assert_failure(checked, "cooling", true);
            assert_eq!(*calls.lock().unwrap(), [target("b", "served")]);
        })
        .await;
        route_witness::clear(key);
    }

    #[tokio::test]
    async fn model_policy_attachment_revoked_while_queued() {
        use crate::media::processor::{MediaProcessor, PendingMedia};
        let key = "attachment-queued";
        let (mut tool, calls) = fixture(key).await;
        let gate = Arc::new(tokio::sync::Semaphore::new(0));
        tool.background.subagent_semaphore = gate.clone();
        let mut cfg = config(RoutingMode::Auto);
        cfg.providers.get_mut("c").unwrap().model_defs[0].input =
            Some(serde_json::from_value(json!({"image": true, "text": true})).unwrap());
        let media = Arc::new(PendingMedia::new(
            Arc::new(MediaProcessor::new(None, None)),
            vec![crate::gateway::channel::Attachment {
                id: "private".into(),
                mime_type: "image/png".into(),
                filename: None,
                size: None,
                url: None,
                path: None,
                data: Some(vec![1]),
                is_voice_note: false,
                is_video_note: false,
            }],
        ));
        catalog::with_test_selectable_models(Some(project(&cfg)), async {
            let notice = media
                .image_instructions(
                    &target("b", "served"),
                    key,
                    "run",
                    &CancellationToken::new(),
                    catalog::selectable_models(),
                )
                .unwrap();
            let (_, ids) = notice.split_once("attachment_refs=").unwrap();
            let ids: serde_json::Value = serde_json::from_str(ids).unwrap();
            let tool = tool.with_pending_media("run", Some(media));
            let started = tool.execute(json!({
                "task":"describe", "model":"c/v/x", "attachment_refs":ids, "run_in_background":true,
            }), CancellationToken::new()).await;
            let ToolResult::Success { output } = started else {
                panic!("{started:?}")
            };
            cfg.fallback_provider
                .as_mut()
                .unwrap()
                .delegation_grants
                .clear();
            catalog::update_configured_selection(&cfg, |_| false);
            gate.add_permits(1);
            let waited = tool
                .execute(
                    json!({
                        "action":"wait", "request_id":output["request_id"], "timeout_secs":5,
                    }),
                    CancellationToken::new(),
                )
                .await;
            assert_failure(waited, "unauthorized", false);
            assert!(calls.lock().unwrap().is_empty());
        })
        .await;
        route_witness::clear(key);
    }

    #[tokio::test]
    async fn model_policy_children_background_rechecks_queued_target() {
        let key = "child-policy-queue";
        let (mut tool, calls) = fixture(key).await;
        let gate = Arc::new(tokio::sync::Semaphore::new(0));
        tool.background.subagent_semaphore = gate.clone();
        catalog::with_test_selectable_models(Some(snapshot(RoutingMode::Auto)), async {
            let started = tool.execute(json!({"run_in_background":true,"batch_tasks":[
                {"task":"inherited"}, {"task":"revoked", "model":"c/v/x"}
            ]}), CancellationToken::new()).await;
            let ToolResult::Success { output } = started else { panic!("{started:?}") };
            let mut revoked = config(RoutingMode::Auto);
            revoked.fallback_provider.as_mut().unwrap().delegation_grants.clear();
            catalog::update_configured_selection(&revoked, |_| false);
            assert!(catalog::selectable_models().unwrap().resolve(Some("c"), "v/x").is_ok());
            gate.add_permits(2);
            for index in 0..2 {
                let waited = tool.execute(json!({"action":"wait", "request_id":output["request_ids"][index], "timeout_secs":5}), CancellationToken::new()).await;
                match (index, waited) {
                    (0, ToolResult::Success { output }) => assert_eq!(output["result"], "b/served"),
                    (1, failure) => assert_failure(failure, "unauthorized", false),
                    (_, other) => panic!("{other:?}"),
                }
            }
            assert_eq!(*calls.lock().unwrap(), [target("b", "served")]);
        }).await;
        route_witness::clear(key);
    }

    #[tokio::test]
    async fn model_policy_children_cancel_queued_batch_without_dialing() {
        let key = "child-policy-cancel";
        let (mut tool, calls) = fixture(key).await;
        let gate = Arc::new(tokio::sync::Semaphore::new(0));
        tool.background.subagent_semaphore = gate.clone();
        catalog::with_test_selectable_models(Some(snapshot(RoutingMode::Auto)), async {
            let cancel = CancellationToken::new();
            let run = tool.execute(
                json!({"batch_tasks":[
                    {"task":"inherited"}, {"task":"cancelled", "model":"c/v/x"}
                ]}),
                cancel.clone(),
            );
            let tracker = &tool.background.background_tracker;
            let stop = async {
                while tracker.running_runs_of_session(key).len() < 2 {
                    tokio::task::yield_now().await;
                }
                cancel.cancel();
            };
            let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
                tokio::join!(run, stop)
            })
            .await
            .unwrap();
            let ToolResult::Success { output } = result else {
                panic!("{result:?}")
            };
            for row in output["results"].as_array().unwrap() {
                assert_eq!(row["status"], "failed");
                assert_eq!(row["kind"], "cancelled");
                assert_eq!(row["retryable"], false);
            }
            gate.add_permits(2);
            assert_eq!(output["results"].as_array().unwrap().len(), 2);
            assert!(tracker.running_runs_of_session(key).is_empty());
            assert!(calls.lock().unwrap().is_empty());
        })
        .await;
        route_witness::clear(key);
    }
}
