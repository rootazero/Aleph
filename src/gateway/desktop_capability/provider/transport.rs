use std::{
    io,
    path::PathBuf,
    process::Stdio,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
};

use aleph_desktop::{
    computer_use_ipc::{
        read_frame, write_frame, OperationResult, ProviderCapabilities, ProviderFrame,
        ProviderIdentity, ProviderOperation, ProviderRequest, ProviderResponse, ResponseBuffer,
        COMPUTER_USE_PROVIDER_PROTOCOL,
    },
    platform::ShellConsentIsolation,
    traits::ax::AxSubmissionGuard,
    DesktopError,
};
use aleph_protocol::desktop_bridge::methods::ax::AxReferenceError;
use async_trait::async_trait;
use tokio::{
    io::{AsyncWrite, BufReader},
    process::{Child, Command},
    sync::{mpsc, oneshot, watch, OwnedRwLockReadGuard, RwLock},
    time::{self, Duration, Instant},
};
use tokio_util::sync::CancellationToken;

use super::ComputerUseDriver;
use crate::{
    capability::computer_use::{ComputerUseError, ComputerUseResidual, ComputerUseRuntime},
    gateway::pty::provider_install::resolve_computer_use_provider,
};

const START_TIMEOUT: Duration = Duration::from_secs(8);
const WRITE_TIMEOUT: Duration = Duration::from_secs(2);
const REAP_TIMEOUT: Duration = Duration::from_secs(3);

pub(super) struct CompanionDriver {
    server: PathBuf,
    failed_start: Mutex<Option<Arc<Companion>>>,
    automation: Arc<RwLock<()>>,
}

impl CompanionDriver {
    pub(super) fn new(server: PathBuf) -> Self {
        Self {
            server,
            failed_start: Mutex::new(None),
            automation: Arc::new(RwLock::new(())),
        }
    }
}

#[async_trait]
impl ComputerUseDriver for CompanionDriver {
    #[cfg(target_os = "macos")]
    fn automation_gate(&self) -> Option<Arc<RwLock<()>>> {
        Some(self.automation.clone())
    }

    async fn start(
        &self,
        generation: u64,
        revision: Option<&str>,
        stop: CancellationToken,
    ) -> Result<Arc<dyn ComputerUseRuntime>, ComputerUseError> {
        let server = self.server.clone();
        let revision = revision.map(str::to_owned);
        let installed = tokio::task::spawn_blocking(move || {
            resolve_computer_use_provider(&server, revision.as_deref())
        })
        .await
        .map_err(unavailable)?
        .map_err(unavailable)?;
        if stop.is_cancelled() {
            return Err(ComputerUseError::Cancelled);
        }
        installed.revalidate().map_err(unavailable)?;
        let identity = ProviderIdentity {
            protocol: COMPUTER_USE_PROVIDER_PROTOCOL,
            generation,
            revision: installed.revision.clone(),
        };
        let mut launch = Command::new(&installed.executable);
        launch.arg(&installed.revision);
        if let Some(helper) = &installed.helper {
            launch.arg(helper);
        }
        launch
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .kill_on_drop(true);
        #[cfg(unix)]
        launch.process_group(0);
        #[cfg(windows)]
        let job =
            crate::gateway::pty::provider::windows_job::ManagedJob::new().map_err(unavailable)?;
        let mut child = launch.spawn().map_err(unavailable)?;
        #[cfg(windows)]
        let tree = job
            .assign(child.raw_handle().expect("new child handle"))
            .map(|()| job);
        #[cfg(unix)]
        let tree = Ok::<_, io::Error>(child.id().expect("new child pid") as i32);
        let stdin = child.stdin.take().expect("piped companion input");
        let stdout = child.stdout.take().expect("piped companion output");
        let (commands, incoming) = mpsc::channel(16);
        let (settle, settled) = watch::channel(None);
        let (ready, startup) = oneshot::channel();
        let stop_work = CancellationToken::new();
        let escape = Arc::new(AtomicU64::new(0));
        let (frames, received) = mpsc::channel(8);
        let reader = tokio::spawn(async move {
            let mut stdout = BufReader::new(stdout);
            while let Ok(frame) = read_frame(&mut stdout).await {
                if frames.send(frame).await.is_err() {
                    break;
                }
            }
        });
        let post_spawn = installed.revalidate().map_err(io::Error::other);
        let mut owner = Owner {
            stdin,
            received,
            incoming,
            stop: stop_work.clone(),
            escape: Arc::clone(&escape),
            sequence: 0,
        };
        let requested = identity.clone();
        tokio::spawn(async move {
            let startup_stop = owner.stop.clone();
            let launched = match (&tree, post_spawn) {
                (Err(error), _) => Err(io::Error::other(error.to_string())),
                (_, Err(error)) => Err(error),
                (Ok(_), Ok(())) => tokio::select! { biased;
                    _ = startup_stop.cancelled() => Err(io::Error::from(io::ErrorKind::Interrupted)),
                    result = time::timeout(START_TIMEOUT, owner.handshake(requested)) => result.unwrap_or_else(|_| Err(io::Error::from(io::ErrorKind::TimedOut))),
                },
            };
            let active = launched.is_ok();
            let _ = ready.send(launched);
            let graceful = active && owner.run().await.is_ok();
            drop(owner);
            reader.abort();
            let _ = reader.await;
            let proof = finish_child(&mut child, tree.ok(), active, graceful).await;
            settle.send_replace(Some(proof));
        });
        let runtime = Arc::new(Companion {
            identity,
            capabilities: ProviderCapabilities::default(),
            commands,
            stop: stop_work,
            settled,
            escape,
            automation: Arc::clone(&self.automation),
        });
        let failure = tokio::select! { biased;
            _ = stop.cancelled() => ComputerUseError::Cancelled,
            result = startup => match result {
                Ok(Ok(capabilities)) => {
                    let mut runtime = runtime;
                    Arc::get_mut(&mut runtime).expect("new companion owner").capabilities = capabilities;
                    return Ok(runtime);
                }
                Ok(Err(error)) => unavailable(error),
                Err(error) => unavailable(error),
            }
        };
        match runtime.retire(Instant::now() + REAP_TIMEOUT * 2).await {
            Ok(()) => Err(failure),
            Err(residual) => {
                *self.failed_start.lock().unwrap() = Some(runtime);
                Err(ComputerUseError::Residual(residual))
            }
        }
    }

    async fn verify_startup_cleanup(&self) -> Result<(), ComputerUseResidual> {
        let runtime = self.failed_start.lock().unwrap().clone();
        if let Some(runtime) = runtime {
            runtime.retire(Instant::now() + REAP_TIMEOUT).await?;
            self.failed_start.lock().unwrap().take();
        }
        Ok(())
    }
}

struct Companion {
    identity: ProviderIdentity,
    capabilities: ProviderCapabilities,
    commands: mpsc::Sender<Invocation>,
    stop: CancellationToken,
    settled: watch::Receiver<Option<Result<(), ComputerUseResidual>>>,
    escape: Arc<AtomicU64>,
    automation: Arc<RwLock<()>>,
}

enum InvocationProtection {
    Ordinary { _guard: OwnedRwLockReadGuard<()> },
    ShellConsent { _guard: ShellConsentIsolation },
}

struct Invocation {
    request: ProviderRequest,
    authorize: Option<AxSubmissionGuard>,
    reply: oneshot::Sender<Result<ProviderResponse, ComputerUseError>>,
    protection: InvocationProtection,
}

impl Companion {
    async fn send_invocation(
        &self,
        request: ProviderRequest,
        authorize: Option<AxSubmissionGuard>,
        protection: InvocationProtection,
    ) -> Result<ProviderResponse, ComputerUseError> {
        let (reply, outcome) = oneshot::channel();
        tokio::select! { biased;
            _ = self.stop.cancelled() => return Err(unavailable("companion is retiring")),
            result = self.commands.send(Invocation { request, authorize, reply, protection }) => result.map_err(unavailable)?,
        }
        outcome.await.map_err(unavailable)?
    }
}

#[async_trait]
impl ComputerUseRuntime for Companion {
    fn revision(&self) -> &str {
        &self.identity.revision
    }

    fn is_serving(&self) -> bool {
        !self.stop.is_cancelled() && !self.commands.is_closed()
    }

    fn capabilities(&self) -> ProviderCapabilities {
        self.capabilities
    }

    fn escape_sequence(&self) -> Option<u64> {
        (self.capabilities.escape_monitor && self.is_serving())
            .then(|| self.escape.load(Ordering::SeqCst))
    }

    async fn retire(&self, deadline: Instant) -> Result<(), ComputerUseResidual> {
        self.stop.cancel();
        let mut settled = self.settled.clone();
        let receipt = time::timeout_at(deadline, settled.wait_for(Option::is_some))
            .await
            .map_err(|_| residual("companion retirement deadline elapsed"))?
            .map_err(|_| residual("companion owner ended without a reap receipt"))?;
        receipt.clone().expect("settled companion")
    }

    async fn invoke(
        &self,
        request: ProviderRequest,
        authorize: Option<AxSubmissionGuard>,
    ) -> Result<ProviderResponse, ComputerUseError> {
        let guard = Arc::clone(&self.automation)
            .try_read_owned()
            .map_err(|_| unavailable("native Shell consent is protected"))?;
        self.send_invocation(
            request,
            authorize,
            InvocationProtection::Ordinary { _guard: guard },
        )
        .await
    }

    fn is_native_serving(&self) -> bool {
        // The generation guard checks eligibility under the provider lock.
        !self.commands.is_closed()
    }

    async fn isolate_shell_consent(&self) -> Result<ShellConsentIsolation, ComputerUseError> {
        let guard = Arc::new(Arc::clone(&self.automation).write_owned().await);
        let request = ProviderRequest {
            call_id: 0,
            generation: self.identity.generation,
            session: None,
            operation: ProviderOperation::ReleaseInputs { session: None },
        };
        let protection = InvocationProtection::ShellConsent {
            _guard: Arc::clone(&guard),
        };
        match self.send_invocation(request, None, protection).await? {
            Ok(OperationResult::Unit) => Ok(guard),
            _ => Err(unavailable(
                "could not verify release of held desktop inputs",
            )),
        }
    }
}

struct Owner<W> {
    stdin: W,
    received: mpsc::Receiver<ProviderFrame>,
    incoming: mpsc::Receiver<Invocation>,
    stop: CancellationToken,
    escape: Arc<AtomicU64>,
    sequence: u64,
}

impl<W: AsyncWrite + Unpin> Owner<W> {
    async fn send(&mut self, frame: ProviderFrame) -> io::Result<()> {
        time::timeout(WRITE_TIMEOUT, write_frame(&mut self.stdin, &frame))
            .await
            .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))?
    }

    async fn handshake(&mut self, identity: ProviderIdentity) -> io::Result<ProviderCapabilities> {
        self.send(ProviderFrame::Hello {
            identity: identity.clone(),
        })
        .await?;
        match self.received.recv().await {
            Some(ProviderFrame::Ready {
                identity: remote,
                capabilities,
            }) if identity == remote => Ok(capabilities),
            _ => Err(protocol_error("invalid companion handshake")),
        }
    }

    async fn run(&mut self) -> io::Result<()> {
        loop {
            tokio::select! { biased;
                _ = self.stop.cancelled() => break,
                frame = self.received.recv() => match frame {
                    Some(ProviderFrame::Escape { sequence }) => self.escape.store(sequence, Ordering::SeqCst),
                    _ => return Err(protocol_error("unexpected idle companion frame or exit")),
                },
                call = self.incoming.recv() => {
                    let Some(call) = call else { break };
                    if call.reply.is_closed() { continue; }
                    if let Err(error) = self.invoke(call).await {
                        if self.stop.is_cancelled() { break; }
                        return Err(error);
                    }
                }
            }
        }
        self.send(ProviderFrame::Shutdown).await?;
        time::timeout(REAP_TIMEOUT, async {
            while let Some(frame) = self.received.recv().await {
                match frame {
                    ProviderFrame::Retired {
                        release_error: None,
                    } => return Ok(()),
                    ProviderFrame::Retired {
                        release_error: Some(error),
                    } => return Err(io::Error::other(error)),
                    ProviderFrame::Escape { .. }
                    | ProviderFrame::ResponseChunk { .. }
                    | ProviderFrame::Preflight { .. } => {}
                    _ => return Err(protocol_error("invalid companion retirement frame")),
                }
            }
            Err(io::Error::from(io::ErrorKind::UnexpectedEof))
        })
        .await
        .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))?
    }

    async fn invoke(&mut self, call: Invocation) -> io::Result<()> {
        let Invocation {
            mut request,
            mut authorize,
            reply,
            protection: _protection,
        } = call;
        self.sequence = self
            .sequence
            .checked_add(1)
            .ok_or_else(|| protocol_error("companion invocation IDs exhausted"))?;
        let call_id = self.sequence;
        request.call_id = call_id;
        let needs_commit = request.operation.requires_commit();
        let ax = matches!(request.operation, ProviderOperation::ActOnReference { .. });
        let mut submitted = false;
        let result = async {
            self.send(ProviderFrame::Request { request: Box::new(request) }).await?;
            let mut response = ResponseBuffer::default();
            let mut preflight = false;
            loop {
                let frame = tokio::select! { biased;
                    _ = self.stop.cancelled() => return Err(io::Error::from(io::ErrorKind::Interrupted)),
                    frame = self.received.recv() => frame,
                };
                match frame {
                    Some(ProviderFrame::Preflight { call_id: remote }) if remote == call_id && needs_commit && !preflight => {
                        preflight = true;
                        let permitted = match authorize.take() {
                            Some(guard) if !reply.is_closed() => tokio::select! { biased;
                                _ = self.stop.cancelled() => false,
                                result = guard.authorize() => result.is_ok(),
                            },
                            _ => false,
                        };
                        // Once a permit might be on the pipe, delivery is uncertain.
                        submitted = permitted;
                        self.send(ProviderFrame::Commit { call_id, permit: permitted }).await?;
                    }
                    Some(ProviderFrame::ResponseChunk { call_id: remote, offset, data, last }) if remote == call_id => {
                        if let Some(value) = response.push(offset, data, last)? {
                            if needs_commit && !submitted && value.is_ok() {
                                return Err(protocol_error("success without submission authority"));
                            }
                            return Ok(value);
                        }
                    }
                    Some(ProviderFrame::Escape { sequence }) => self.escape.store(sequence, Ordering::SeqCst),
                    _ => return Err(protocol_error("invalid companion response")),
                }
            }
        }.await;
        match result {
            Ok(result) => {
                let _ = reply.send(Ok(result));
                Ok(())
            }
            Err(error) => {
                let result = if submitted {
                    let error = if ax {
                        DesktopError::AxReference {
                            code: AxReferenceError::NativeActionUnsettled,
                            message: "Companion lost after native submission permit".into(),
                        }
                    } else {
                        DesktopError::BridgeFailed(
                            "Desktop mutation outcome is unknown after companion submission".into(),
                        )
                    };
                    Ok(Err(error))
                } else {
                    Err(unavailable(&error))
                };
                let _ = reply.send(result);
                Err(error)
            }
        }
    }
}

#[cfg(unix)]
type Tree = i32;
#[cfg(windows)]
type Tree = crate::gateway::pty::provider::windows_job::ManagedJob;

async fn finish_child(
    child: &mut Child,
    tree: Option<Tree>,
    active: bool,
    graceful: bool,
) -> Result<(), ComputerUseResidual> {
    if graceful {
        if let Ok(Ok(status)) = time::timeout(REAP_TIMEOUT, child.wait()).await {
            if status.success() && tree_absent(tree.as_ref()).await {
                return Ok(());
            }
        }
    }
    match &tree {
        #[cfg(unix)]
        Some(group) => {
            // SAFETY: the group ID came from our freshly spawned child.
            if unsafe { libc::kill(-*group, libc::SIGKILL) } != 0
                && io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
            {
                return Err(residual("could not signal companion process group"));
            }
        }
        #[cfg(windows)]
        Some(job) => job
            .terminate()
            .map_err(|error| residual(error.to_string()))?,
        None => {
            let _ = child.start_kill();
        }
    }
    time::timeout(REAP_TIMEOUT, child.wait())
        .await
        .map_err(|_| residual("companion process did not exit"))?
        .map_err(|error| residual(error.to_string()))?;
    if !tree_absent(tree.as_ref()).await {
        return Err(residual("companion descendants remain"));
    }
    if active && !graceful {
        return Err(residual(
            "companion exited without verified held-input cleanup",
        ));
    }
    Ok(())
}

#[cfg(unix)]
async fn tree_absent(tree: Option<&Tree>) -> bool {
    let Some(group) = tree else { return false };
    time::timeout(REAP_TIMEOUT, async {
        loop {
            // SAFETY: signal zero only queries the launched process group.
            if unsafe { libc::kill(-*group, 0) } != 0
                && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
            {
                return true;
            }
            time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap_or(false)
}

#[cfg(windows)]
async fn tree_absent(tree: Option<&Tree>) -> bool {
    let Some(job) = tree else { return false };
    time::timeout(REAP_TIMEOUT, async {
        loop {
            match job.active_processes() {
                Ok(0) => return true,
                Ok(_) => time::sleep(Duration::from_millis(25)).await,
                Err(_) => return false,
            }
        }
    })
    .await
    .unwrap_or(false)
}

fn residual(reason: impl Into<String>) -> ComputerUseResidual {
    ComputerUseResidual {
        reason: reason.into(),
    }
}
fn unavailable(error: impl std::fmt::Display) -> ComputerUseError {
    ComputerUseError::Unavailable(error.to_string())
}
fn protocol_error(detail: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, detail)
}

#[cfg(test)]
#[path = "transport_tests.rs"]
mod tests;
