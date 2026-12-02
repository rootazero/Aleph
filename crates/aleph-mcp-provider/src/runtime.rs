use std::{
    collections::{HashMap, HashSet},
    io,
    sync::Arc,
    time::Duration,
};

use aleph_mcp_provider_ipc::{
    ConnectionKey, CoreFrame, Diagnosis, PreflightTarget, ProviderFrame, Request, Response,
    WireError, WireFailure,
};
use aleph_ssrf_connect::SsrfPolicy;
use tokio::{
    io::{AsyncRead, AsyncWrite},
    sync::mpsc,
    task::JoinSet,
};
use tokio_util::sync::CancellationToken;

use crate::{
    binding::{Binding, Invocation, Reply},
    read_frame,
    sampling::Callbacks,
    transport::{header_map, preflight},
    write_frame,
};

const MAX_BINDINGS: usize = 128;
const MAX_REQUESTS: usize = 128;
const PREFLIGHT_TIMEOUT: Duration = Duration::from_secs(10);

struct Operation {
    id: u64,
    result: Reply,
    binding: Option<(ConnectionKey, BindingOperation)>,
}

enum BindingOperation {
    Connect(Arc<Binding>),
    Retire { cleanup_failed: bool },
}

/// Drive the private stdio protocol. Outbound requests use the shared SSRF policy.
pub async fn serve<R, W>(input: R, output: W) -> Result<(), WireError>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Send + Unpin + 'static,
{
    serve_with_policy(input, output, SsrfPolicy::default()).await
}

pub(crate) async fn serve_with_policy<R, W>(
    mut input: R,
    mut output: W,
    policy: SsrfPolicy,
) -> Result<(), WireError>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Send + Unpin + 'static,
{
    let Some(first) = read_frame(&mut input).await? else {
        return Ok(());
    };
    let CoreFrame::Request {
        id,
        request: Request::Hello { hello },
    } = first
    else {
        return Err(WireError::UnexpectedFrame);
    };
    hello.validate_protocol()?;
    let generation = hello.provider_generation;
    write_frame(
        &mut output,
        &ProviderFrame::Response {
            id,
            result: Ok(Response::Hello { hello }),
        },
    )
    .await?;
    let (frames, mut outgoing) = mpsc::channel(MAX_REQUESTS);
    let mut writer = tokio::spawn(async move {
        while let Some(frame) = outgoing.recv().await {
            if let Err(error) = write_frame(&mut output, &frame).await {
                if error == WireError::FrameTooLarge
                    && let ProviderFrame::Response { id, .. } = frame
                {
                    write_frame(
                        &mut output,
                        &ProviderFrame::Response {
                            id,
                            result: Err(WireFailure::OutcomeUnknown {
                                diagnosis: Diagnosis::Capacity,
                            }),
                        },
                    )
                    .await?;
                    continue;
                }
                return Err(error);
            }
        }
        Ok(())
    });
    let callbacks = Arc::new(Callbacks::new(frames.clone()));
    let mut engine = Engine {
        generation,
        frames,
        callbacks,
        policy: Arc::new(policy),
        bindings: HashMap::new(),
        admitted: HashSet::new(),
        active: HashMap::new(),
        closing: HashSet::new(),
        operations: JoinSet::new(),
        cleanup_failed: false,
    };
    let end = tokio::select! {
        result = engine.read(&mut input) => result,
        result = &mut writer => {
            engine.close().await;
            return result.unwrap_or(Err(WireError::Io(io::ErrorKind::BrokenPipe)));
        }
    };
    if let Ok(Some(shutdown_id)) = end {
        let closed = engine.close().await;
        let result = if closed {
            Ok(Response::Shutdown)
        } else {
            Err(cleanup_failure())
        };
        engine.respond(shutdown_id, result).await;
        drop(engine);
        writer
            .await
            .map_err(|_| WireError::Io(io::ErrorKind::BrokenPipe))??;
        return Ok(());
    }
    writer.abort();
    let _ = writer.await;
    let closed = engine.close().await;
    end?;
    if !closed {
        return Err(WireError::Io(io::ErrorKind::Other));
    }
    Ok(())
}

struct Engine {
    generation: u64,
    frames: mpsc::Sender<ProviderFrame>,
    callbacks: Arc<Callbacks>,
    policy: Arc<SsrfPolicy>,
    bindings: HashMap<ConnectionKey, Arc<Binding>>,
    admitted: HashSet<ConnectionKey>,
    active: HashMap<u64, Option<CancellationToken>>,
    closing: HashSet<ConnectionKey>,
    operations: JoinSet<Operation>,
    cleanup_failed: bool,
}

impl Engine {
    async fn read<R: AsyncRead + Unpin>(
        &mut self,
        input: &mut R,
    ) -> Result<Option<u64>, WireError> {
        loop {
            // A read can be partially complete when an operation finishes.
            let read = read_frame(input);
            tokio::pin!(read);
            let frame = loop {
                tokio::select! {
                    biased;
                    operation = self.operations.join_next(), if !self.operations.is_empty() => {
                        let operation = operation.unwrap().map_err(|_| WireError::Io(io::ErrorKind::Other))?;
                        self.complete(operation).await;
                    }
                    frame = &mut read => break frame?,
                }
            };
            let Some(frame) = frame else {
                return Ok(None);
            };
            match frame {
                CoreFrame::CallbackResponse { id, key, result } => {
                    self.callbacks.complete(id, key, result)
                }
                CoreFrame::Request { id, request } => {
                    if self.active.contains_key(&id) {
                        return Err(WireError::CorrelationId);
                    }
                    if matches!(request, Request::Shutdown) {
                        return Ok(Some(id));
                    }
                    self.dispatch(id, request).await;
                }
            }
        }
    }

    async fn dispatch(&mut self, id: u64, request: Request) {
        let reply = match request {
            Request::Hello { .. } => rejected(Diagnosis::InvalidRequest),
            Request::Shutdown => unreachable!(),
            Request::Cancel { request_id } => {
                let cancelled = self
                    .active
                    .get(&request_id)
                    .and_then(Option::as_ref)
                    .is_some_and(|cancel| {
                        if cancel.is_cancelled() {
                            return false;
                        }
                        cancel.cancel();
                        true
                    });
                Ok(Response::Cancel { cancelled })
            }
            Request::List => Ok(Response::List {
                bindings: self
                    .bindings
                    .values()
                    .map(|binding| binding.summary())
                    .collect(),
            }),
            Request::Snapshot { key } => self.lookup(&key).map(|binding| Response::Snapshot {
                snapshot: binding.snapshot(),
            }),
            Request::Preflight {
                target: PreflightTarget::Provider,
            } => Ok(Response::Preflight),
            Request::Disconnect { key } => match self.lookup(&key) {
                Ok(binding) => {
                    self.active.insert(id, None);
                    self.retire(id, key, binding, Ok(Response::Disconnect));
                    return;
                }
                Err(failure) => Err(failure),
            },
            _ if self.active.len() >= MAX_REQUESTS => rejected(Diagnosis::Capacity),
            Request::Connect { spec } => {
                if !self.valid(&spec.key) || self.admitted.contains(&spec.key) {
                    rejected(Diagnosis::InvalidRequest)
                } else if self.bindings.len() >= MAX_BINDINGS {
                    rejected(Diagnosis::Capacity)
                } else {
                    let key = spec.key.clone();
                    let (binding, mut initial) = Binding::start(
                        spec,
                        self.frames.clone(),
                        self.callbacks.clone(),
                        self.policy.clone(),
                    );
                    self.admitted.insert(key.clone());
                    self.bindings.insert(key.clone(), binding.clone());
                    let cancel = CancellationToken::new();
                    self.active.insert(id, Some(cancel.clone()));
                    self.operations.spawn(async move {
                        let result = tokio::select! {
                            biased;
                            _ = cancel.cancelled() => rejected(Diagnosis::Cancelled),
                            result = &mut initial => result.unwrap_or_else(|_| rejected(Diagnosis::Internal)),
                        };
                        Operation { id, result, binding: Some((key, BindingOperation::Connect(binding))) }
                    });
                    return;
                }
            }
            Request::CallTool {
                key,
                name,
                arguments,
            } => {
                if self.invoke(id, &key, Invocation::CallTool(name, arguments)) {
                    return;
                }
                rejected(Diagnosis::ConnectionUnavailable)
            }
            Request::ReadResource { key, uri } => {
                if self.invoke(id, &key, Invocation::ReadResource(uri)) {
                    return;
                }
                rejected(Diagnosis::ConnectionUnavailable)
            }
            Request::GetPrompt {
                key,
                name,
                arguments,
            } => {
                if self.invoke(id, &key, Invocation::GetPrompt(name, arguments)) {
                    return;
                }
                rejected(Diagnosis::ConnectionUnavailable)
            }
            Request::Preflight {
                target: PreflightTarget::Remote { key, url, headers },
            } => {
                if !self.valid(&key) {
                    rejected(Diagnosis::InvalidRequest)
                } else {
                    let policy = self.policy.clone();
                    self.spawn(id, move |cancel| async move {
                        let headers = header_map(HashMap::<String, String>::from(headers)).map_err(|error| error.wire(false))?;
                        tokio::select! {
                            biased;
                            _ = cancel.cancelled() => rejected(Diagnosis::Cancelled),
                            result = tokio::time::timeout(PREFLIGHT_TIMEOUT, preflight(&url, headers, &policy, PREFLIGHT_TIMEOUT)) => {
                                result.map_err(|_| WireFailure::NotDispatched { diagnosis: Diagnosis::TimedOut })?
                                    .map(|()| Response::Preflight).map_err(|error| error.wire(false))
                            }
                        }
                    });
                    return;
                }
            }
        };
        self.respond(id, reply).await;
    }

    fn valid(&self, key: &ConnectionKey) -> bool {
        key.provider_generation == self.generation
    }

    fn lookup(&self, key: &ConnectionKey) -> Result<Arc<Binding>, WireFailure> {
        if !self.valid(key) {
            return Err(WireFailure::NotDispatched {
                diagnosis: Diagnosis::InvalidRequest,
            });
        }
        self.bindings
            .get(key)
            .filter(|_| !self.closing.contains(key))
            .cloned()
            .ok_or(WireFailure::NotDispatched {
                diagnosis: Diagnosis::ConnectionUnavailable,
            })
    }

    fn invoke(&mut self, id: u64, key: &ConnectionKey, invocation: Invocation) -> bool {
        let Ok(binding) = self.lookup(key) else {
            return false;
        };
        self.spawn(id, move |cancel| async move {
            binding.invoke(invocation, cancel).await
        });
        true
    }

    fn spawn<F, Fut>(&mut self, id: u64, work: F)
    where
        F: FnOnce(CancellationToken) -> Fut + Send + 'static,
        Fut: Future<Output = Reply> + Send + 'static,
    {
        let cancel = CancellationToken::new();
        self.active.insert(id, Some(cancel.clone()));
        self.operations.spawn(async move {
            Operation {
                id,
                result: work(cancel).await,
                binding: None,
            }
        });
    }

    fn retire(&mut self, id: u64, key: ConnectionKey, binding: Arc<Binding>, reply: Reply) {
        self.closing.insert(key.clone());
        binding.stop.cancel();
        self.operations.spawn(async move {
            let cleanup = binding.join().await;
            let cleanup_failed = cleanup.is_err();
            Operation {
                id,
                result: cleanup.and(reply),
                binding: Some((key, BindingOperation::Retire { cleanup_failed })),
            }
        });
    }

    async fn complete(&mut self, operation: Operation) {
        let Operation {
            id,
            result,
            binding,
        } = operation;
        let cancel = self.active.remove(&id).flatten();
        match binding {
            Some((key, BindingOperation::Connect(binding)))
                if cancel.is_some_and(|cancel| cancel.is_cancelled()) =>
            {
                self.active.insert(id, None);
                self.retire(id, key, binding, rejected(Diagnosis::Cancelled));
                return;
            }
            Some((key, BindingOperation::Retire { cleanup_failed })) => {
                self.cleanup_failed |= cleanup_failed;
                self.bindings.remove(&key);
                self.closing.remove(&key);
            }
            _ => {}
        }
        self.respond(id, result).await;
    }

    async fn respond(&self, id: u64, result: Reply) {
        let _ = self
            .frames
            .send(ProviderFrame::Response { id, result })
            .await;
    }

    async fn close(&mut self) -> bool {
        for binding in self.bindings.values() {
            binding.stop.cancel();
        }
        for cancel in self.active.values().flatten() {
            cancel.cancel();
        }
        while let Some(result) = self.operations.join_next().await {
            match result {
                Ok(operation) => self.complete(operation).await,
                Err(_) => self.cleanup_failed = true,
            }
        }
        for (_, binding) in self.bindings.drain() {
            self.cleanup_failed |= binding.join().await.is_err();
        }
        !self.cleanup_failed
    }
}

fn rejected(diagnosis: Diagnosis) -> Reply {
    Err(WireFailure::NotDispatched { diagnosis })
}

fn cleanup_failure() -> WireFailure {
    WireFailure::OutcomeUnknown {
        diagnosis: Diagnosis::Internal,
    }
}
