use std::{
    collections::{HashMap, VecDeque},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, LazyLock,
    },
    time::{Duration, Instant},
};

use async_trait::async_trait;
use futures::{stream::FuturesUnordered, StreamExt};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use crate::{
    capability::backend::TOOL_NAMESPACE,
    error::{AlephError, Result},
    tools::{
        concurrency::{claims_conflict, ConcurrencyClaim},
        scoped::ScopedToolService,
        service::ToolService,
        AlephTool,
    },
};

use super::runtime::{CodeModeRuntime, CodeModeSession, HostOperation, HostReply, HostResponder};

pub(crate) const NAME: &str = "codemode";
const MAX_IN_FLIGHT: usize = 4;

pub(crate) struct Invocation {
    pub tools: Arc<ScopedToolService>,
    pub cancel: CancellationToken,
    pub deadline: Instant,
}

tokio::task_local! {
    static INVOCATION: Invocation;
}

pub(crate) async fn with_invocation<T>(
    invocation: Option<Invocation>,
    operation: impl std::future::Future<Output = T>,
) -> T {
    match invocation {
        Some(invocation) => INVOCATION.scope(invocation, operation).await,
        None => operation.await,
    }
}

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CodeModeRequest {
    /// JavaScript script body with await, describe, call, and emit.
    pub script: String,
}

#[derive(Clone)]
pub(crate) struct CodeModeTool;

#[async_trait]
impl AlephTool for CodeModeTool {
    const NAME: &'static str = NAME;
    const DESCRIPTION: &'static str = "Compose authorized tools using a bounded JavaScript script. \
        Use `await describe()` to list capability IDs and `await describe(id)` for an input schema. \
        `await call(id, input)` returns `{ok, output}` or `{ok: false, error}`. Use `Promise.all` for \
        independent calls and `emit(value)` to return selected JSON. Await calls before returning.";
    type Args = CodeModeRequest;
    type Output = Value;

    async fn call(&self, args: Self::Args) -> Result<Self::Output> {
        static RUNTIME: LazyLock<CodeModeRuntime> = LazyLock::new(CodeModeRuntime::new);
        let (tools, cancel, deadline) = INVOCATION
            .try_with(|invocation| {
                (
                    invocation.tools.clone(),
                    invocation.cancel.clone(),
                    invocation.deadline,
                )
            })
            .map_err(|_| AlephError::tool("Code Mode requires an admitted Code session turn"))?;
        if crate::tools::execution_journal::ExecutionJournal::in_handler().is_none() {
            return Err(AlephError::tool("Code Mode requires an execution journal"));
        }
        let deadline = deadline.min(Instant::now() + Duration::from_secs(30));
        let stopped = Arc::new(AtomicBool::new(false));
        let session = RUNTIME
            .start(args.script, stopped.clone(), deadline)
            .map_err(|error| AlephError::tool(format!("Code Mode runtime: {error:?}")))?;
        run_host(tools, session, cancel, deadline, stopped).await
    }
}

struct PendingCall {
    name: String,
    input: Value,
    claim: ConcurrencyClaim,
    reply: HostResponder,
}

fn unavailable() -> HostReply {
    HostReply::Error {
        kind: "tool_not_found".into(),
        message: "Capability is unavailable in this Code session".into(),
    }
}

fn tool_name(id: &str) -> Option<&str> {
    let (namespace, name) = id.rsplit_once('/')?;
    (namespace == TOOL_NAMESPACE && !name.is_empty() && name != NAME).then_some(name)
}

async fn describe(tools: &ScopedToolService, id: Option<&str>) -> HostReply {
    match id {
        Some(id) => {
            let Some(name) = tool_name(id) else {
                return unavailable();
            };
            match tools.describe(name).await {
                Some(tool) => HostReply::Value(json!({
                    "id": id, "description": tool.description, "input_schema": tool.input_schema,
                })),
                None => unavailable(),
            }
        }
        None => {
            let ids: Vec<_> = tools
                .dispatchable_list()
                .await
                .into_iter()
                .filter(|tool| tool.name != NAME)
                .map(|tool| format!("{TOOL_NAMESPACE}/{}", tool.name))
                .collect();
            HostReply::Value(json!({ "tools": ids }))
        }
    }
}

async fn run_host(
    tools: Arc<ScopedToolService>,
    session: CodeModeSession,
    cancel: CancellationToken,
    deadline: Instant,
    stopped: Arc<AtomicBool>,
) -> Result<Value> {
    let CodeModeSession {
        mut requests,
        mut result,
    } = session;
    let child_cancel = cancel.child_token();
    let _cancel_on_drop = child_cancel.clone().drop_guard();
    let mut queue = VecDeque::<PendingCall>::new();
    let mut active = HashMap::new();
    let mut calls = FuturesUnordered::new();
    let timer = tokio::time::sleep_until(deadline.into());
    tokio::pin!(timer);
    let mut call_id = 0u32;
    let mut requests_open = true;
    let outcome = loop {
        while active.len() < MAX_IN_FLIGHT
            && queue.front().is_some_and(|next| {
                active
                    .values()
                    .all(|claim| !claims_conflict(claim, &next.claim))
            })
        {
            if cancel.is_cancelled() || Instant::now() >= deadline {
                break;
            }
            let task = queue.pop_front().expect("front is ready");
            call_id += 1;
            let id = call_id;
            active.insert(id, task.claim.clone());
            let tools = tools.clone();
            let cancel = child_cancel.child_token();
            calls.push(async move {
                let output = tools
                    .execute_code_mode_child(&task.name, task.input, cancel, task.claim)
                    .await;
                let reply = match output {
                    Ok(output) => HostReply::Value(output.value),
                    Err(error) => HostReply::Error {
                        kind: error.kind().label().into(),
                        message: error.to_string(),
                    },
                };
                let _ = task.reply.send(reply);
                id
            });
        }
        tokio::select! {
            biased;
            _ = cancel.cancelled() => break Err(AlephError::tool("Code Mode cancelled")),
            _ = &mut timer => break Err(AlephError::tool("Code Mode deadline exceeded")),
            done = &mut result => break done
                .map_err(|_| AlephError::tool("Code Mode runtime disconnected"))
                .and_then(|done| done.map_err(|error| AlephError::tool(format!("Code Mode runtime: {error:?}")))),
            Some(id) = calls.next(), if !calls.is_empty() => { active.remove(&id); }
            request = requests.recv(), if requests_open => {
                let Some(request) = request else { requests_open = false; continue };
                match (request.operation, request.reply) {
                    (HostOperation::Describe { id }, Some(reply)) => {
                        let description = tokio::select! {
                            biased;
                            _ = cancel.cancelled() => break Err(AlephError::tool("Code Mode cancelled")),
                            _ = &mut timer => break Err(AlephError::tool("Code Mode deadline exceeded")),
                            description = describe(&tools, id.as_deref()) => description,
                        };
                        let _ = reply.send(description);
                    }
                    (HostOperation::Call { capability_id, input }, Some(reply)) => {
                        if let Some(name) = tool_name(&capability_id) {
                            let claim = tokio::select! {
                                biased;
                                _ = cancel.cancelled() => break Err(AlephError::tool("Code Mode cancelled")),
                                _ = &mut timer => break Err(AlephError::tool("Code Mode deadline exceeded")),
                                claim = tools.call_concurrency_claim(name, &input) => claim,
                            };
                            queue.push_back(PendingCall { name: name.into(), input, claim, reply });
                        } else {
                            let _ = reply.send(unavailable());
                        }
                    }
                    (HostOperation::Emit { .. }, None) => {}
                    _ => break Err(AlephError::tool("Invalid Code Mode host request")),
                }
            }
        }
    };
    stopped.store(true, Ordering::Release);
    child_cancel.cancel();
    drop(queue);
    drop(requests);
    while calls.next().await.is_some() {}
    outcome.map(|emitted| json!({ "emitted": emitted }))
}
