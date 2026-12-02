use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use aleph_mcp_provider_ipc::Diagnosis;
use async_trait::async_trait;
use reqwest::header::HeaderMap;
use serde_json::{Value, json};
use tokio::{
    sync::{Notify, oneshot},
    task::JoinSet,
};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

use crate::{
    error::{EngineError, Result},
    jsonrpc::{JsonRpcNotification, JsonRpcRequest, JsonRpcResponse},
    modern::McpDialect,
    sampling::SamplingHandler,
};

pub(crate) mod process;
mod remote;
mod secret_env;
mod stdio;

pub(crate) use remote::{RemoteTransport, preflight};
pub(crate) use stdio::StdioTransport;

#[async_trait]
pub(crate) trait McpTransport: Send + Sync {
    async fn send_request(&self, request: &JsonRpcRequest) -> Result<JsonRpcResponse> {
        self.send_request_with_headers(request, &[]).await
    }
    async fn send_request_with_headers(
        &self,
        request: &JsonRpcRequest,
        headers: &[(String, String)],
    ) -> Result<JsonRpcResponse>;
    async fn send_notification(&self, notification: &JsonRpcNotification) -> Result<()>;
    async fn close(&self) -> Result<()>;
    fn diagnostic_secrets(&self) -> Vec<String> {
        Vec::new()
    }
    fn mirrors_param_headers(&self) -> bool {
        false
    }
    fn set_dialect(&self, _dialect: &McpDialect) {}
}

const MAX_REVERSE_REQUESTS: usize = 16;

tokio::task_local! {
    pub(crate) static INVOCATION_REVERSE: Arc<InvocationReverse>;
}

#[derive(Default)]
pub(crate) struct InvocationReverse {
    cancelled: CancellationToken,
    tasks: Mutex<TaskTracker>,
}

impl InvocationReverse {
    pub(crate) async fn close(&self) {
        let tracker = {
            let tasks = self.tasks.lock().unwrap();
            tasks.close();
            tasks.clone()
        };
        self.cancelled.cancel();
        tracker.wait().await;
    }
}

type PendingEntry<T> = (oneshot::Sender<T>, Option<Arc<InvocationReverse>>);

struct PendingState<T> {
    requests: HashMap<u64, PendingEntry<T>>,
    abandoned: bool,
}

pub(super) struct PendingRequests<T>(Mutex<PendingState<T>>);

impl<T> Default for PendingRequests<T> {
    fn default() -> Self {
        Self(Mutex::new(PendingState {
            requests: HashMap::new(),
            abandoned: false,
        }))
    }
}

impl<T> PendingRequests<T> {
    pub(super) fn insert(&self, id: u64) -> (PendingRequest<'_, T>, oneshot::Receiver<T>) {
        let (tx, rx) = oneshot::channel();
        let scope = INVOCATION_REVERSE.try_with(Arc::clone).ok();
        self.0.lock().unwrap().requests.insert(id, (tx, scope));
        (PendingRequest { pending: self, id }, rx)
    }

    pub(super) fn take(&self, id: u64) -> Option<oneshot::Sender<T>> {
        self.0
            .lock()
            .unwrap()
            .requests
            .remove(&id)
            .map(|(tx, _)| tx)
    }

    pub(super) fn spawn_reverse<F, Fut>(
        &self,
        jobs: &mut JoinSet<()>,
        waiting: Option<u64>,
        work: F,
    ) where
        F: FnOnce(bool) -> Fut,
        Fut: Future<Output = ()> + Send + 'static,
    {
        while jobs.try_join_next().is_some() {}
        if jobs.len() >= MAX_REVERSE_REQUESTS {
            return;
        }
        let (associated, scope) = {
            let pending = self.0.lock().unwrap();
            let requests = &pending.requests;
            if let Some(id) = waiting {
                (
                    requests.contains_key(&id),
                    requests.get(&id).and_then(|(_, scope)| scope.clone()),
                )
            } else if requests.len() == 1 && !pending.abandoned {
                (
                    true,
                    requests
                        .values()
                        .next()
                        .and_then(|(_, scope)| scope.clone()),
                )
            } else {
                // A shared stream cannot attribute a reverse request among
                // concurrent operations or one that ended without a receipt.
                (!requests.is_empty(), None)
            }
        };
        let future = work(associated);
        if let Some(scope) = scope {
            let tracker = scope.tasks.lock().unwrap();
            if !tracker.is_closed() {
                let token = tracker.token();
                let cancelled = scope.cancelled.clone();
                jobs.spawn(async move {
                    let _token = token;
                    tokio::select! {
                        biased;
                        _ = cancelled.cancelled() => {},
                        () = future => {},
                    }
                });
            }
        } else {
            jobs.spawn(future);
        }
    }
}

pub(super) struct PendingRequest<'a, T> {
    pending: &'a PendingRequests<T>,
    id: u64,
}

impl<T> Drop for PendingRequest<'_, T> {
    fn drop(&mut self) {
        let mut pending = self.pending.0.lock().unwrap();
        if let Some((_, Some(_))) = pending.requests.remove(&self.id) {
            pending.abandoned = true;
        }
    }
}

#[derive(Clone)]
pub(crate) struct Events {
    pub changed: Arc<Notify>,
    pub lost: CancellationToken,
    pub sampling: Option<Arc<SamplingHandler>>,
    pub timeout: Duration,
}

impl Events {
    fn notification(&self, method: &str) {
        if matches!(
            method,
            "notifications/tools/list_changed"
                | "notifications/resources/list_changed"
                | "notifications/prompts/list_changed"
        ) {
            self.changed.notify_one();
        }
    }

    async fn reply(&self, message: Value, associated: bool) -> Value {
        let id = message.get("id").cloned().unwrap_or(Value::Null);
        let method = message.get("method").and_then(Value::as_str);
        if method == Some("ping") {
            return json!({"jsonrpc":"2.0", "id":id, "result":{}});
        }
        if associated
            && method == Some("sampling/createMessage")
            && let Some(handler) = &self.sampling
        {
            let params = message.get("params").cloned().unwrap_or(Value::Null);
            let result = tokio::time::timeout(self.timeout, handler.sample(params)).await;
            return match result {
                Ok(Ok(response)) => json!({"jsonrpc":"2.0", "id":id, "result":response}),
                _ => {
                    json!({"jsonrpc":"2.0", "id":id, "error":{"code":-32603, "message":"Sampling request failed"}})
                }
            };
        }
        json!({"jsonrpc":"2.0", "id":id, "error":{"code":-32601, "message":"Method unavailable"}})
    }
}

fn result_message(value: Value, id: u64) -> Result<JsonRpcResponse> {
    let response: JsonRpcResponse = serde_json::from_value(value).map_err(|_| malformed())?;
    if response.jsonrpc != "2.0"
        || response.id != Some(id)
        || response.result.is_some() == response.error.is_some()
    {
        return Err(malformed());
    }
    Ok(response)
}

fn malformed() -> EngineError {
    EngineError::Transport(Diagnosis::ProtocolError)
}

pub(crate) fn header_map(values: impl IntoIterator<Item = (String, String)>) -> Result<HeaderMap> {
    let mut headers = HeaderMap::new();
    for (name, value) in values {
        let name = reqwest::header::HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| EngineError::Local(Diagnosis::InvalidRequest))?;
        let mut value = reqwest::header::HeaderValue::from_str(&value)
            .map_err(|_| EngineError::Local(Diagnosis::InvalidRequest))?;
        value.set_sensitive(true);
        headers.insert(name, value);
    }
    Ok(headers)
}

#[cfg(test)]
mod reverse_tests {
    use super::*;

    #[tokio::test]
    async fn invocation_close_joins_attributed_reverse_work() {
        let pending = PendingRequests::<()>::default();
        let scope = Arc::new(InvocationReverse::default());
        let (_request, _response) = INVOCATION_REVERSE
            .scope(scope.clone(), async { pending.insert(1) })
            .await;
        let mut jobs = JoinSet::new();
        let (started, entered) = oneshot::channel();
        let (lifetime, mut completion) = oneshot::channel::<()>();
        pending.spawn_reverse(&mut jobs, None, |associated| async move {
            assert!(associated);
            let _lifetime = lifetime;
            started.send(()).unwrap();
            std::future::pending::<()>().await;
        });
        entered.await.unwrap();
        scope.close().await;
        assert!(matches!(
            completion.try_recv(),
            Err(oneshot::error::TryRecvError::Closed)
        ));
        assert!(jobs.join_next().await.unwrap().is_ok());
    }
}
