use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use aleph_protocol::subagents_provider::{
    CallId, ChildHandle, HostOperation, HostResult, ModelDelta, ProviderFault, ProviderMessage,
};
use aleph_subagents_provider_ipc::PendingCalls;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

const CANCELLATION_ACK_TIMEOUT: Duration = Duration::from_secs(3);

type Reply = Result<HostResult, ProviderFault>;
type DeltaSink = Arc<dyn Fn(ModelDelta) + Send + Sync>;

#[derive(Default)]
struct HostCalls {
    pending: PendingCalls<Reply>,
    sinks: std::collections::HashMap<CallId, DeltaSink>,
}

#[derive(Clone)]
pub(crate) struct HostClient {
    calls: Arc<Mutex<HostCalls>>,
    sender: mpsc::Sender<ProviderMessage>,
    closed: CancellationToken,
}

impl HostClient {
    pub(crate) fn new(sender: mpsc::Sender<ProviderMessage>, closed: CancellationToken) -> Self {
        Self {
            calls: Arc::default(),
            sender,
            closed,
        }
    }

    pub(crate) async fn send(&self, message: ProviderMessage) -> Result<(), ProviderFault> {
        tokio::select! {
            biased;
            _ = self.closed.cancelled() => Err(disconnected()),
            result = self.sender.send(message) => result.map_err(|_| disconnected()),
        }
    }

    pub(crate) async fn call(
        &self,
        child: ChildHandle,
        operation: HostOperation,
        cancel: &CancellationToken,
        on_delta: Option<DeltaSink>,
    ) -> Reply {
        let permit = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(ProviderFault::Cancelled),
            _ = self.closed.cancelled() => return Err(disconnected()),
            result = self.sender.reserve() => result.map_err(|_| disconnected())?,
        };
        let (call, mut reply) = {
            let mut calls = self.calls();
            let (call, rx) = calls
                .pending
                .reserve()
                .map_err(|error| ProviderFault::Unavailable(error.to_string()))?;
            if let Some(sink) = on_delta {
                calls.sinks.insert(call, sink);
            }
            permit.send(ProviderMessage::HostCall {
                call,
                child,
                operation,
            });
            (call, rx)
        };
        let _cleanup = RetireCall { client: self, call };
        tokio::select! {
            biased;
            _ = self.closed.cancelled() => Err(disconnected()),
            _ = cancel.cancelled() => {
                // Keep the correlation registered until the host acknowledges
                // cancellation or the bounded wait expires.
                let acknowledge = async {
                    self.send(ProviderMessage::CancelHostCall(call)).await?;
                    reply.await.map_err(|_| disconnected())
                };
                match tokio::time::timeout(CANCELLATION_ACK_TIMEOUT, acknowledge).await {
                    Ok(Ok(Err(error @ ProviderFault::EffectOutcomeUnknown(_)))) => Err(error),
                    Ok(Ok(_)) => Err(ProviderFault::Cancelled),
                    Ok(Err(error)) => Err(error),
                    Err(_) => Err(ProviderFault::EffectOutcomeUnknown("host cancellation was not acknowledged".into())),
                }
            }
            result = &mut reply => result.map_err(|_| disconnected())?,
        }
    }

    pub(crate) fn delta(&self, call: CallId, delta: ModelDelta) {
        let sink = self.calls().sinks.get(&call).cloned();
        if let Some(sink) = sink {
            sink(delta);
        }
    }

    pub(crate) fn result(&self, call: CallId, reply: Reply) {
        let mut calls = self.calls();
        calls.sinks.remove(&call);
        calls.pending.settle(call, reply);
    }

    pub(crate) fn clear(&self) {
        let mut calls = self.calls();
        calls.sinks.clear();
        calls.pending.clear();
    }

    fn calls(&self) -> MutexGuard<'_, HostCalls> {
        self.calls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

struct RetireCall<'a> {
    client: &'a HostClient,
    call: CallId,
}

impl Drop for RetireCall<'_> {
    fn drop(&mut self) {
        self.client.result(self.call, Err(disconnected()));
    }
}

fn disconnected() -> ProviderFault {
    ProviderFault::Unavailable("Subagents Core connection closed".into())
}
