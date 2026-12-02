use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

use aleph_mcp_provider_ipc::{
    AccessHeaders, CallbackRequest, CallbackResponse, ConnectionKey, Diagnosis, ProviderFrame,
    WireFailure,
};
use serde_json::Value;
use tokio::sync::{mpsc, oneshot};

use crate::{
    error::{EngineError, Result},
    protocol::{SamplingRequest, SamplingResponse},
};

type Reply = std::result::Result<CallbackResponse, WireFailure>;

pub(crate) struct Callbacks {
    next: AtomicU64,
    pending: Mutex<HashMap<u64, (ConnectionKey, oneshot::Sender<Reply>)>>,
    output: mpsc::Sender<ProviderFrame>,
}

impl Callbacks {
    pub fn new(output: mpsc::Sender<ProviderFrame>) -> Self {
        Self {
            next: AtomicU64::new(1),
            pending: Mutex::new(HashMap::new()),
            output,
        }
    }

    pub fn complete(&self, id: u64, key: ConnectionKey, result: Reply) {
        let mut pending = self.pending.lock().unwrap();
        if pending
            .get(&id)
            .is_some_and(|(expected, _)| expected == &key)
            && let Some((_, sender)) = pending.remove(&id)
        {
            let _ = sender.send(result);
        }
    }

    pub async fn oauth(&self, key: &ConnectionKey) -> Result<AccessHeaders> {
        match self.send(key, CallbackRequest::OAuthRefresh).await? {
            CallbackResponse::OAuthRefresh { headers } => Ok(headers),
            _ => Err(EngineError::Local(Diagnosis::ProtocolError)),
        }
    }

    async fn send(
        &self,
        key: &ConnectionKey,
        request: CallbackRequest,
    ) -> Result<CallbackResponse> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        {
            let mut pending = self.pending.lock().unwrap();
            if pending.len() >= 128 {
                return Err(EngineError::Local(Diagnosis::Capacity));
            }
            pending.insert(id, (key.clone(), tx));
        }
        let _guard = Pending(self, id);
        self.output
            .send(ProviderFrame::CallbackRequest {
                id,
                key: key.clone(),
                request,
            })
            .await
            .map_err(|_| EngineError::Local(Diagnosis::ConnectionUnavailable))?;
        rx.await
            .map_err(|_| EngineError::Local(Diagnosis::ConnectionUnavailable))?
            .map_err(|failure| {
                let diagnosis = match failure {
                    WireFailure::NotDispatched { diagnosis }
                    | WireFailure::Definitive { diagnosis }
                    | WireFailure::OutcomeUnknown { diagnosis } => diagnosis,
                    WireFailure::ToolError { .. } => Diagnosis::ProtocolError,
                };
                EngineError::Local(diagnosis)
            })
    }
}

struct Pending<'a>(&'a Callbacks, u64);
impl Drop for Pending<'_> {
    fn drop(&mut self) {
        self.0.pending.lock().unwrap().remove(&self.1);
    }
}

pub(crate) struct SamplingHandler {
    pub key: ConnectionKey,
    pub callbacks: Arc<Callbacks>,
}

impl SamplingHandler {
    pub async fn sample(&self, params: Value) -> Result<SamplingResponse> {
        let request = parse(params)?;
        match self
            .callbacks
            .send(&self.key, CallbackRequest::Sampling { request })
            .await?
        {
            CallbackResponse::Sampling { response } => Ok(response),
            _ => Err(EngineError::Local(Diagnosis::ProtocolError)),
        }
    }

    pub async fn mrtr(&self, input_id: &str, params: Value) -> Result<SamplingResponse> {
        let request = parse(params)?;
        let callback = CallbackRequest::MrtrSampling {
            input_id: input_id.into(),
            request,
        };
        match self.callbacks.send(&self.key, callback).await? {
            CallbackResponse::MrtrSampling {
                input_id: actual,
                response,
            } if actual == input_id => Ok(response),
            _ => Err(EngineError::Local(Diagnosis::ProtocolError)),
        }
    }
}

fn parse(params: Value) -> Result<SamplingRequest> {
    serde_json::from_value(params).map_err(|_| EngineError::Local(Diagnosis::ProtocolError))
}
