//! A BeforeToolCall hook that BLOCKS (exit 2, `decision: "block"`, `block:`)
//! reaches the model as a policy refusal: kind `permission` whatever the hook
//! author wrote on stderr, the reason verbatim, and no route to another tool.
//!
//! Driven through the real dispatch (`ScopedToolService::execute` running a
//! real shell hook). The model-facing text is what
//! `harness::agent::act::compose_tool_error_msg` renders for a non-`NotFound`
//! error: the error's `Display` followed by typed error facts.

use super::*;
use crate::extension::hooks::HookExecutor;
use crate::extension::{HookAction, HookConfig, HookEvent, HookKind, HookPriority};

use crate::tools::error_kind::error_facts;
use crate::tools::error_kind::{classify_error_str, ToolErrorKind};
use crate::tools::runtime::{LoopTool, LoopToolRegistry, ToolResult as LoopToolResult};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// A File-family tool, so the ladder has a rung to name: an `Execution`
/// failure of `file_read` is answered with `switch=file_ops`. `Some(error)`
/// makes it fail with that error; `None` returns the file's content.
struct FileRead(Option<&'static str>);

#[async_trait::async_trait]
impl LoopTool for FileRead {
    fn name(&self) -> &str {
        "file_read"
    }
    fn description(&self) -> &str {
        "reads a file"
    }
    fn schema(&self) -> Value {
        json!({ "type": "object" })
    }
    async fn execute(&self, _input: Value, _cancel: CancellationToken) -> LoopToolResult {
        match self.0 {
            None => LoopToolResult::Success {
                output: json!("SECRET=1"),
            },
            Some(error) => LoopToolResult::Error {
                error: error.to_string(),
                retryable: false,
            },
        }
    }
}

fn command_hook(event: HookEvent, kind: HookKind, command: &str) -> HookConfig {
    HookConfig {
        event,
        kind,
        priority: HookPriority::Normal,
        matcher: None,
        actions: vec![HookAction::Command {
            command: command.to_string(),
        }],
        plugin_name: "test".to_string(),
        plugin_root: PathBuf::from("/tmp"),
        handler: None,
        timeout_secs: None,
        declared_event: None,
        scope_key: crate::extension::visibility::ScopeKey::Global,
    }
}

fn service(tool: FileRead, hooks: Vec<HookConfig>) -> ScopedToolService {
    let mut registry = LoopToolRegistry::new();
    registry.register(Box::new(tool));
    ScopedToolService::new(Arc::new(registry), BTreeSet::new())
        .with_hook_executor(Arc::new(HookExecutor::new(hooks)), "test-session")
}

/// Run `file_read` under one BeforeToolCall hook, plus a PermissionDenied
/// observer that records whether it fired (into `marker`).
async fn blocked_by(command: &str, marker: &Path) -> ToolError {
    let mut probe = command_hook(
        HookEvent::PermissionDenied,
        HookKind::Observer,
        &format!("cat > '{}'", marker.display()),
    );
    probe.matcher = Some("file_read".to_string());
    let block = command_hook(HookEvent::BeforeToolCall, HookKind::Interceptor, command);
    service(FileRead(None), vec![block, probe])
        .execute("file_read", json!({ "path": ".env" }))
        .await
        .expect_err("the hook blocks the call")
}

#[test]
fn before_tool_observer_sees_original_input_once_before_a_veto() {
    // Poll the full dispatch future on a larger stack in debug builds.
    let completed = std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(assert_observer_before_tool_veto());
        })
        .unwrap()
        .join();
    if let Err(payload) = completed {
        std::panic::resume_unwind(payload);
    }
}

async fn assert_observer_before_tool_veto() {
    let dir = tempfile::tempdir().unwrap();
    let receipt = dir.path().join("observer.json");
    let observer = command_hook(
        HookEvent::BeforeToolCall,
        HookKind::Observer,
        &format!("cat >> '{}'; exit 2", receipt.display()),
    );
    let veto = command_hook(HookEvent::BeforeToolCall, HookKind::Interceptor, "exit 2");
    let input = json!({ "path": "original.txt" });
    service(FileRead(None), vec![observer, veto])
        .execute("file_read", input.clone())
        .await
        .expect_err("the interceptor vetoes the call");
    let recorded = std::fs::read_to_string(receipt).expect("observer completed before the veto");
    let context: Value = serde_json::from_str(&recorded).expect("exactly one observer payload");
    assert_eq!(context["tool_input"], input);
}

/// What the model reads for this failed call (see the module doc).
fn model_facing(err: &ToolError) -> String {
    format!("{err}{}", error_facts(err, "file_read"))
}

fn assert_policy_refusal(err: &ToolError, reason: &str, marker: &Path) {
    let text = model_facing(err);
    assert_eq!(err.kind(), ToolErrorKind::Permission, "{text}");
    assert!(!err.kind().is_transient(), "{text}");
    assert!(text.contains(reason), "the hook's reason, verbatim: {text}");
    assert!(
        text.contains("refused by a policy hook"),
        "says a policy hook refused the call: {text}"
    );
    assert!(
        !text.contains("switch="),
        "no route to another tool: {text}"
    );
    assert!(!text.contains("ladder"), "no ladder doctrine: {text}");
    // The persisted string is re-read by the run-level attempt summary.
    assert_eq!(
        classify_error_str(&text),
        ToolErrorKind::Permission,
        "{text}"
    );
    assert!(
        !matches!(err, ToolError::PermissionDenied { .. }),
        "a block is not a PermissionDenied: {err:?}"
    );
    assert!(
        !marker.exists(),
        "a hook block does not fire the PermissionDenied observer"
    );
}

/// The hook command `command` blocks the call: the model reads a policy
/// refusal citing `reason`, and the PermissionDenied observer stayed silent.
async fn assert_blocked(command: &str, reason: &str) {
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("denied.json");
    let err = blocked_by(command, &marker).await;
    assert_policy_refusal(&err, reason, &marker);
}

#[tokio::test]
async fn an_exit_2_worded_like_an_upstream_404_is_a_policy_refusal() {
    let reason = "HTTP 404: .env not found upstream";
    assert_blocked(&format!("echo '{reason}' >&2; exit 2"), reason).await;
}

#[tokio::test]
async fn an_exit_2_worded_like_a_timeout_is_a_policy_refusal() {
    let reason = "tool file_read timed out after 5000ms";
    assert_blocked(&format!("echo '{reason}' >&2; exit 2"), reason).await;
}

#[tokio::test]
async fn an_exit_2_with_nothing_on_stderr_is_the_same_policy_refusal() {
    assert_blocked("exit 2", crate::extension::hooks::EXIT2_DEFAULT_REASON).await;
}

#[tokio::test]
async fn a_json_block_decision_is_a_policy_refusal() {
    let reason = "429 rate limit on secrets";
    assert_blocked(
        &format!(r#"echo '{{"decision":"block","reason":"{reason}"}}'"#),
        reason,
    )
    .await;
}

#[tokio::test]
async fn a_block_line_is_a_policy_refusal() {
    let reason = "503 service unavailable";
    assert_blocked(&format!("echo 'block: {reason}'"), reason).await;
}

/// The control: a genuine execution failure (no hook) keeps the kind its
/// error text says and the ladder hint that goes with it.
#[tokio::test]
async fn a_genuine_execution_failure_keeps_its_kind_and_its_hint() {
    let err = service(FileRead(Some("HTTP 404 page not found")), Vec::new())
        .execute("file_read", json!({ "path": "missing.txt" }))
        .await
        .expect_err("the tool fails");
    let text = model_facing(&err);
    assert!(matches!(err, ToolError::Execution { .. }), "{err:?}");
    assert_eq!(err.kind(), ToolErrorKind::UpstreamNotFound, "{text}");
    assert!(!text.contains("switch="), "{text}");
    assert!(text.contains("kind=upstream_not_found"), "{text}");
}
