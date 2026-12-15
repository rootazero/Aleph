use std::{
    collections::{HashMap, VecDeque},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

use aleph_mcp_provider_ipc::{
    AccessHeaders, BindingSummary, CatalogSnapshot, ConnectionKey, ConnectionSpec,
    ConnectionStatus, ConnectionTransport, Diagnosis, ProviderFrame, Response, WireFailure,
    encode_frame_body, types::TransportPreference,
};
use aleph_ssrf_connect::SsrfPolicy;
use serde_json::Value;
use tokio::{
    sync::{Notify, RwLock, mpsc, oneshot, watch},
    time::{Instant, MissedTickBehavior},
};
use tokio_util::sync::CancellationToken;

use crate::{
    connection::{CatalogData, McpServerConnection, ParamHeaders, strip_server_prefix},
    error::{DISPATCHED, EngineError, Result},
    sampling::{Callbacks, SamplingHandler},
    transport::{
        Events, INVOCATION_REVERSE, InvocationReverse, McpTransport, RemoteTransport,
        StdioTransport, header_map,
    },
};

const HEALTH_INTERVAL: Duration = Duration::from_secs(30);
const HEALTH_THRESHOLD: u8 = 3;
const RECONNECT_ATTEMPTS: u32 = 3;

pub(crate) type Reply = std::result::Result<Response, WireFailure>;
type CleanupResult = std::result::Result<(), WireFailure>;

pub(crate) struct Binding {
    pub stop: CancellationToken,
    state: Mutex<State>,
    issued_revision: AtomicU64,
    done: watch::Receiver<Option<CleanupResult>>,
    invocations: RwLock<()>,
    timeout: Duration,
    restarts: Mutex<VecDeque<Instant>>,
}

struct State {
    catalog: CatalogSnapshot,
    ready: Option<Ready>,
    param_headers: Arc<ParamHeaders>,
    expires_at: Option<std::time::Instant>,
}

#[derive(Clone)]
struct Ready {
    connection: Arc<McpServerConnection>,
    events: Events,
    reconnect: Arc<Notify>,
    reconnect_reason: Arc<Mutex<Option<Diagnosis>>>,
}

pub(crate) enum Invocation {
    CallTool(String, Value),
    ReadResource(String),
    GetPrompt(String, Option<HashMap<String, Value>>),
}

impl Binding {
    pub fn start(
        spec: ConnectionSpec,
        output: mpsc::Sender<ProviderFrame>,
        callbacks: Arc<Callbacks>,
        policy: Arc<SsrfPolicy>,
    ) -> (Arc<Self>, oneshot::Receiver<Reply>) {
        let stop = CancellationToken::new();
        let timeout = Duration::from_secs(spec.timeout_seconds.unwrap_or(300).max(1));
        let catalog = catalog(spec.key.clone(), 0, ConnectionStatus::Connecting);
        let (done_tx, done) = watch::channel(None);
        let (initial_tx, initial) = oneshot::channel();
        let binding = Arc::new(Self {
            stop,
            issued_revision: AtomicU64::new(0),
            state: Mutex::new(State {
                catalog,
                ready: None,
                param_headers: Arc::default(),
                expires_at: None,
            }),
            done,
            invocations: RwLock::new(()),
            timeout,
            restarts: Mutex::new(VecDeque::new()),
        });
        let worker = binding.clone();
        tokio::spawn(async move {
            let result = worker
                .run(spec, output, callbacks, policy, initial_tx)
                .await;
            done_tx.send_replace(Some(result));
        });
        (binding, initial)
    }

    pub fn summary(&self) -> BindingSummary {
        summary(&self.state.lock().unwrap().catalog)
    }

    pub fn snapshot(&self) -> CatalogSnapshot {
        let snapshot = self.state.lock().unwrap().catalog.clone();
        self.issued_revision
            .store(snapshot.revision, Ordering::Release);
        snapshot
    }

    pub async fn join(&self) -> CleanupResult {
        let mut done = self.done.clone();
        done.wait_for(Option::is_some)
            .await
            .map_err(|_| cleanup_failure())
            .map(|result| result.clone().unwrap())?
    }

    // Capture the revision issued on this ordered pipe before the worker can be delayed.
    pub fn invoke(
        self: Arc<Self>,
        invocation: Invocation,
        cancel: CancellationToken,
    ) -> impl Future<Output = Reply> {
        let issued = self.issued_revision.load(Ordering::Acquire);
        async move { self.invoke_at(issued, invocation, cancel).await }
    }

    async fn invoke_at(
        &self,
        issued: u64,
        invocation: Invocation,
        cancel: CancellationToken,
    ) -> Reply {
        let dispatch = Arc::new(AtomicBool::new(false));
        let result = DISPATCHED.scope(dispatch.clone(), async {
            let _invocation = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(EngineError::Local(Diagnosis::Cancelled)),
                _ = self.stop.cancelled() => return Err(EngineError::Local(Diagnosis::Cancelled)),
                invocation = self.invocations.read() => invocation,
            };
            let (ready, param_headers) = {
                let state = self.state.lock().unwrap();
                if state.catalog.revision != issued {
                    return Err(EngineError::Local(Diagnosis::ConnectionUnavailable));
                }
                let ready = state.ready.clone().ok_or(EngineError::Local(Diagnosis::ConnectionUnavailable))?;
                if let Invocation::CallTool(name, _) = &invocation
                    && !state.catalog.tools.iter().any(|tool| tool.name == *name || strip_server_prefix(&tool.name, &state.catalog.key.server_id) == name) {
                    return Err(EngineError::Local(Diagnosis::InvalidRequest));
                }
                (ready, state.param_headers.clone())
            };
            let operation = async {
                let connection = &ready.connection;
                match invocation {
                    Invocation::CallTool(name, args) => {
                        connection.call_tool(&name, args, &param_headers).await.map(|content| Response::CallTool { content })
                    }
                    Invocation::ReadResource(uri) => connection.read_resource(&uri).await.map(|content| Response::ReadResource { content }),
                    Invocation::GetPrompt(name, args) => connection.get_prompt(&name, args).await.map(|result| Response::GetPrompt { result }),
                }
            };
            let reverse = Arc::new(InvocationReverse::default());
            let operation = INVOCATION_REVERSE.scope(reverse.clone(), operation);
            let result = tokio::select! {
                biased;
                _ = cancel.cancelled() => Err(EngineError::Local(Diagnosis::Cancelled)),
                _ = self.stop.cancelled() => Err(EngineError::Local(Diagnosis::Cancelled)),
                _ = ready.events.lost.cancelled() => Err(EngineError::Transport(Diagnosis::TransportLost)),
                operation = tokio::time::timeout(self.timeout, operation) => operation.unwrap_or(Err(EngineError::Local(Diagnosis::TimedOut))),
            };
            reverse.close().await;
            if let Err(error) = &result {
                let diagnosis = error.diagnosis();
                if matches!(diagnosis, Diagnosis::AuthExpired | Diagnosis::SessionExpired) {
                    let mut reason = ready.reconnect_reason.lock().unwrap();
                    if *reason != Some(Diagnosis::AuthExpired) { *reason = Some(diagnosis); }
                    ready.reconnect.notify_one();
                }
            }
            result
        }).await;
        result.map_err(|error| error.wire(dispatch.load(Ordering::Acquire)))
    }

    async fn run(
        &self,
        mut spec: ConnectionSpec,
        output: mpsc::Sender<ProviderFrame>,
        callbacks: Arc<Callbacks>,
        policy: Arc<SsrfPolicy>,
        initial: oneshot::Sender<Reply>,
    ) -> CleanupResult {
        let sampling = spec.sampling_enabled.then(|| {
            Arc::new(SamplingHandler {
                key: spec.key.clone(),
                callbacks: callbacks.clone(),
            })
        });
        let first = self
            .open_with_auth(&mut spec, &callbacks, &sampling, &policy, false)
            .await;
        let (mut ready, data) = match first {
            Ok(connected) => connected,
            Err(error) => {
                let failure = error.wire(false);
                if !self.stop.is_cancelled() {
                    self.publish_status(&spec.key, failed_status(failure.clone()), &output)
                        .await;
                }
                let _ = initial.send(Err(failure));
                return if matches!(error, EngineError::Cleanup) {
                    Err(cleanup_failure())
                } else {
                    Ok(())
                };
            }
        };
        if let Err(error) = self.publish_ready(&spec.key, &ready, data, &output).await {
            let cleanup = self.close(&ready).await;
            let failure = cleanup
                .as_ref()
                .err()
                .cloned()
                .unwrap_or_else(|| error.wire(false));
            if !self.stop.is_cancelled() {
                self.publish_status(&spec.key, failed_status(failure.clone()), &output)
                    .await;
            }
            let _ = initial.send(Err(failure));
            return cleanup;
        }
        let binding = self.summary();
        self.issued_revision
            .store(binding.revision, Ordering::Release);
        let _ = initial.send(Ok(Response::Connect { binding }));
        loop {
            let failure = self.monitor(&spec.key, &ready, &output).await;
            if let Err(failure) = self.close(&ready).await {
                if !self.stop.is_cancelled() {
                    self.publish_status(&spec.key, failed_status(failure.clone()), &output)
                        .await;
                }
                return Err(failure);
            }
            let Some(failure) = failure else {
                return Ok(());
            };
            self.publish_status(&spec.key, failed_status(failure.wire(false)), &output)
                .await;
            let mut refresh_auth = failure.diagnosis() == Diagnosis::AuthExpired;
            let mut restarted = None;
            // Preserve the existing restart cap in a rolling five-minute window.
            while let Some(delay) = self.restart_delay() {
                tokio::select! {
                    biased;
                    _ = self.stop.cancelled() => return Ok(()),
                    _ = tokio::time::sleep(delay) => {},
                }
                match self
                    .open_with_auth(&mut spec, &callbacks, &sampling, &policy, refresh_auth)
                    .await
                {
                    Ok((next, data)) => {
                        match self.publish_ready(&spec.key, &next, data, &output).await {
                            Ok(()) => {
                                restarted = Some(next);
                                break;
                            }
                            Err(error) => {
                                self.close(&next).await?;
                                self.publish_status(
                                    &spec.key,
                                    failed_status(error.wire(false)),
                                    &output,
                                )
                                .await;
                            }
                        }
                    }
                    Err(EngineError::Cleanup) => return Err(cleanup_failure()),
                    Err(error) => {
                        if self.stop.is_cancelled() {
                            return Ok(());
                        }
                        self.publish_status(&spec.key, failed_status(error.wire(false)), &output)
                            .await;
                    }
                }
                refresh_auth = false;
            }
            let Some(next) = restarted else {
                return Ok(());
            };
            ready = next;
        }
    }

    async fn open_with_auth(
        &self,
        spec: &mut ConnectionSpec,
        callbacks: &Callbacks,
        sampling: &Option<Arc<SamplingHandler>>,
        policy: &Arc<SsrfPolicy>,
        refresh_auth: bool,
    ) -> Result<(Ready, CatalogData)> {
        let mut result = if refresh_auth {
            Err(EngineError::Local(Diagnosis::AuthExpired))
        } else {
            self.open(spec, sampling, policy).await
        };
        if result
            .as_ref()
            .is_err_and(|error| error.diagnosis() == Diagnosis::AuthExpired)
            && let ConnectionTransport::Remote { headers, .. } = &mut spec.transport
        {
            *headers = self.until_stopped(callbacks.oauth(&spec.key)).await?;
            result = self.open(spec, sampling, policy).await;
        }
        result
    }

    async fn open(
        &self,
        spec: &ConnectionSpec,
        sampling: &Option<Arc<SamplingHandler>>,
        policy: &Arc<SsrfPolicy>,
    ) -> Result<(Ready, CatalogData)> {
        match &spec.transport {
            ConnectionTransport::Stdio {
                command,
                args,
                env,
                cwd,
                requires_runtime,
            } => {
                let events = self.events(sampling.clone());
                let transport = StdioTransport::spawn(
                    command,
                    args,
                    env,
                    cwd.as_deref(),
                    requires_runtime.as_deref(),
                    events.clone(),
                )
                .await?;
                self.initialize(spec, Arc::new(transport), events).await
            }
            ConnectionTransport::Remote {
                url,
                headers,
                preference,
            } => {
                let headers = header_map(HashMap::<String, String>::from(AccessHeaders::clone(
                    headers,
                )))?;
                let mut mode = matches!(preference, TransportPreference::Sse);
                loop {
                    let events = self.events(sampling.clone());
                    let result = match self
                        .until_stopped(RemoteTransport::open(
                            url,
                            headers.clone(),
                            mode,
                            events.clone(),
                            policy.clone(),
                        ))
                        .await
                    {
                        Ok(transport) => self.initialize(spec, Arc::new(transport), events).await,
                        Err(error) => Err(error),
                    };
                    if mode
                        || !matches!(preference, TransportPreference::Auto)
                        || self.stop.is_cancelled()
                        || !result.as_ref().is_err_and(|error| {
                            !matches!(error, EngineError::Cleanup)
                                && !matches!(
                                    error.diagnosis(),
                                    Diagnosis::AuthExpired
                                        | Diagnosis::Unauthorized
                                        | Diagnosis::InvalidRequest
                                )
                        })
                    {
                        return result;
                    }
                    mode = true;
                }
            }
        }
    }

    fn events(&self, sampling: Option<Arc<SamplingHandler>>) -> Events {
        Events {
            changed: Arc::new(Notify::new()),
            lost: self.stop.child_token(),
            sampling,
            timeout: self.timeout,
        }
    }

    async fn initialize(
        &self,
        spec: &ConnectionSpec,
        transport: Arc<dyn McpTransport>,
        events: Events,
    ) -> Result<(Ready, CatalogData)> {
        let result = self
            .until_stopped(async {
                let connection = McpServerConnection::with_transport(
                    &spec.key.server_id,
                    transport.clone(),
                    events.sampling.clone(),
                )
                .await?;
                let data = connection.fetch_catalog().await?;
                Ok((connection, data))
            })
            .await;
        match result {
            Ok((connection, data)) => Ok((
                Ready {
                    connection: Arc::new(connection),
                    events,
                    reconnect: Arc::new(Notify::new()),
                    reconnect_reason: Arc::new(Mutex::new(None)),
                },
                data,
            )),
            Err(error) => {
                transport.close().await?;
                Err(error)
            }
        }
    }

    async fn until_stopped<T>(&self, future: impl Future<Output = Result<T>>) -> Result<T> {
        tokio::select! {
            biased;
            _ = self.stop.cancelled() => Err(EngineError::Local(Diagnosis::Cancelled)),
            result = tokio::time::timeout(self.timeout, future) => result.map_err(|_| EngineError::Local(Diagnosis::TimedOut))?,
        }
    }

    async fn monitor(
        &self,
        key: &ConnectionKey,
        ready: &Ready,
        output: &mpsc::Sender<ProviderFrame>,
    ) -> Option<EngineError> {
        let mut health =
            tokio::time::interval_at(Instant::now() + HEALTH_INTERVAL, HEALTH_INTERVAL);
        health.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut failures = 0;
        loop {
            let refresh = tokio::select! {
                biased;
                _ = self.stop.cancelled() => return None,
                _ = ready.events.lost.cancelled() => return Some(EngineError::Transport(Diagnosis::TransportLost)),
                _ = ready.reconnect.notified() => return Some(EngineError::Local(ready.reconnect_reason.lock().unwrap().take().unwrap_or(Diagnosis::TransportLost))),
                _ = ready.events.changed.notified() => true,
                _ = health.tick() => self.state.lock().unwrap().expires_at.is_some_and(|expiry| std::time::Instant::now() >= expiry),
            };
            let result = self
                .until_stopped(async {
                    if refresh {
                        let data = ready.connection.fetch_catalog().await?;
                        self.publish_ready(key, ready, data, output).await
                    } else {
                        ready.connection.ping().await
                    }
                })
                .await;
            match result {
                Ok(()) => failures = 0,
                Err(error) => {
                    if self.stop.is_cancelled() {
                        return None;
                    }
                    failures += 1;
                    if failures >= HEALTH_THRESHOLD
                        || matches!(
                            error.diagnosis(),
                            Diagnosis::AuthExpired | Diagnosis::SessionExpired
                        )
                    {
                        return Some(error);
                    }
                }
            }
        }
    }

    fn restart_delay(&self) -> Option<Duration> {
        let mut restarts = self.restarts.lock().unwrap();
        let now = Instant::now();
        restarts.retain(|attempt| now.duration_since(*attempt) < Duration::from_secs(300));
        let count = restarts.len() as u32;
        if count >= RECONNECT_ATTEMPTS {
            return None;
        }
        restarts.push_back(now);
        Some(Duration::from_secs(1 << count))
    }

    async fn close(&self, ready: &Ready) -> CleanupResult {
        self.state.lock().unwrap().ready = None;
        ready.events.lost.cancel();
        let _exclusive = self.invocations.write().await;
        ready
            .connection
            .close()
            .await
            .map_err(|_| cleanup_failure())
    }

    async fn publish_ready(
        &self,
        key: &ConnectionKey,
        ready: &Ready,
        data: CatalogData,
        output: &mpsc::Sender<ProviderFrame>,
    ) -> Result<()> {
        let revision = self.summary().revision + 1;
        let next = CatalogSnapshot {
            key: key.clone(),
            revision,
            status: ConnectionStatus::Ready,
            tools: data.tools,
            resources: data.resources,
            resource_templates: data.resource_templates,
            prompts: data.prompts,
            instructions: data.instructions,
        };
        encode_frame_body(&ProviderFrame::Response {
            id: u64::MAX,
            result: Ok(Response::Snapshot {
                snapshot: next.clone(),
            }),
        })
        .map_err(|_| EngineError::Local(Diagnosis::Capacity))?;
        let next = State {
            catalog: next,
            ready: Some(ready.clone()),
            param_headers: Arc::new(data.param_headers),
            expires_at: data.expires_at,
        };
        self.publish(next, output).await
    }

    async fn publish_status(
        &self,
        key: &ConnectionKey,
        status: ConnectionStatus,
        output: &mpsc::Sender<ProviderFrame>,
    ) {
        let previous = self.summary();
        if previous.status != status {
            let catalog = catalog(key.clone(), previous.revision + 1, status);
            let _ = self
                .publish(
                    State {
                        catalog,
                        ready: None,
                        param_headers: Arc::default(),
                        expires_at: None,
                    },
                    output,
                )
                .await;
        }
    }

    async fn publish(&self, next: State, output: &mpsc::Sender<ProviderFrame>) -> Result<()> {
        let permit = tokio::select! {
            biased;
            _ = self.stop.cancelled() => return Err(EngineError::Local(Diagnosis::Cancelled)),
            result = output.reserve() => result.map_err(|_| EngineError::Local(Diagnosis::ConnectionUnavailable))?,
        };
        let frame = ProviderFrame::CatalogChanged {
            key: next.catalog.key.clone(),
            revision: next.catalog.revision,
        };
        *self.state.lock().unwrap() = next;
        permit.send(frame);
        Ok(())
    }
}

fn catalog(key: ConnectionKey, revision: u64, status: ConnectionStatus) -> CatalogSnapshot {
    CatalogSnapshot {
        key,
        revision,
        status,
        tools: Vec::new(),
        resources: Vec::new(),
        resource_templates: Vec::new(),
        prompts: Vec::new(),
        instructions: None,
    }
}

fn summary(catalog: &CatalogSnapshot) -> BindingSummary {
    BindingSummary {
        key: catalog.key.clone(),
        revision: catalog.revision,
        status: catalog.status.clone(),
    }
}

fn failed_status(failure: WireFailure) -> ConnectionStatus {
    if matches!(
        failure,
        WireFailure::NotDispatched {
            diagnosis: Diagnosis::AuthExpired | Diagnosis::Unauthorized
        } | WireFailure::Definitive {
            diagnosis: Diagnosis::AuthExpired | Diagnosis::Unauthorized
        }
    ) {
        ConnectionStatus::NeedsLogin
    } else {
        ConnectionStatus::Failed { failure }
    }
}

fn cleanup_failure() -> WireFailure {
    WireFailure::OutcomeUnknown {
        diagnosis: Diagnosis::Internal,
    }
}
