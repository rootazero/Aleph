use std::collections::HashMap;
use std::io;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aleph_sandbox_provider_ipc::{
    capabilities::TerminalAdapter,
    execution_modes,
    queue::{outbound, Outbound},
    read_frame, write_frame, ExecutionId, ExecutionMode, ExecutionPlan, NativeExecutionEvidence,
    NativePreflight, ObservationVersion, OutputStream, PreflightOutcome, SandboxEvent,
    SandboxRequest, TerminalBinding, TerminalState, MAX_IN_FLIGHT_JOBS, OBSERVATIONS_ENV,
    PROTOCOL_VERSION, PROVIDER_ID,
};
use tokio::io::AsyncReadExt;
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, oneshot, OwnedSemaphorePermit, Semaphore};
use tokio::time::{self, Instant};
use tokio_util::sync::CancellationToken;

use super::{execution_error, NativeProviderObservation, SandboxError, TerminalObservation};
use crate::gateway::pty::provider_install::{resolve_sandbox_provider, InstalledTerminalProvider};

pub(super) mod dialogue;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod spawn;

const HELLO_WAIT: Duration = Duration::from_secs(3);
const CONFIG_WAIT: Duration = Duration::from_secs(5);
const STOP_WAIT: Duration = Duration::from_secs(3);
const CHILD_WAIT: Duration = Duration::from_secs(2);

pub(super) struct Connection {
    pub generation: u64,
    pub revision: String,
    #[cfg(test)]
    pub pid: u32,
    pub out: Outbound<SandboxRequest>,
    sequence: tokio::sync::Mutex<u64>,
    writer: Option<Arc<tokio::sync::Mutex<Wire>>>,
    capacity: Arc<Semaphore>,
    jobs: Mutex<HashMap<ExecutionId, JobRoute>>,
    native: Option<Mutex<NativeProviderObservation>>,
    pub(super) terminal_adapters: Vec<TerminalAdapter>,
    pub closed: CancellationToken,
    cleanup_confirmed: CancellationToken,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    descriptors: aleph_sandbox_provider_ipc::workspace_fd::DescriptorSocket,
}

struct Wire {
    stdin: tokio::process::ChildStdin,
    launched: u64,
    advanced: Arc<tokio::sync::Notify>,
}

#[cfg(unix)]
impl Wire {
    /// Called only under the sole writer lock, before passing any descriptors.
    /// An empty pipe avoids Linux page fragmentation and a partially drained
    /// Darwin ring. Readers can only increase space while the lock is held.
    fn check_packet(&self, bytes: usize) -> io::Result<()> {
        use std::os::fd::AsRawFd;
        let fd = self.stdin.as_raw_fd();
        #[cfg(target_os = "linux")]
        let (used, capacity) = {
            let mut used: libc::c_int = 0;
            // SAFETY: stdin owns the live fd, and FIONREAD writes one int.
            let capacity = unsafe { libc::fcntl(fd, libc::F_GETPIPE_SZ) };
            if capacity <= 0 || unsafe { libc::ioctl(fd, libc::FIONREAD, &mut used) } < 0 {
                return Err(io::Error::last_os_error());
            }
            (used, capacity as usize)
        };
        #[cfg(target_os = "macos")]
        let (used, capacity) = {
            // Darwin reports the peer buffer in pipe_stat. FIONREAD on the
            // write end instead reports the reverse direction.
            let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
            // SAFETY: fstat initializes the struct on success, while stdin is borrowed.
            if unsafe { libc::fstat(fd, stat.as_mut_ptr()) } != 0 {
                return Err(io::Error::last_os_error());
            }
            let stat = unsafe { stat.assume_init() };
            (stat.st_size, stat.st_blksize.max(0) as usize)
        };
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        let (used, capacity) = (
            0,
            unsafe { libc::fpathconf(fd, libc::_PC_PIPE_BUF) }.max(0) as usize,
        );
        if bytes > capacity {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "guarded launch exceeds provider pipe capacity",
            ));
        }
        if used != 0 {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        Ok(())
    }
}

struct JobRoute {
    events: mpsc::Sender<JobEvent>,
    mode: ExecutionMode,
    eof: [bool; 2],
    managed_reaped: bool,
    terminal: Option<TerminalRoute>,
    _capacity: OwnedSemaphorePermit,
}

#[derive(Default)]
struct TerminalRoute {
    current: Option<(TerminalBinding, TerminalState)>,
}

impl JobRoute {
    fn record(&mut self, event: &SandboxEvent) -> io::Result<bool> {
        match event {
            SandboxEvent::TerminalState { binding, state, .. } => {
                let route = self
                    .terminal
                    .as_mut()
                    .ok_or_else(|| io::Error::other("unnegotiated terminal state"))?;
                if !binding.follows(route.current.map(|(previous, _)| previous)) {
                    return Err(io::Error::other("invalid terminal question"));
                }
                route.current = Some((*binding, *state));
            }
            SandboxEvent::OutputEof { stream, .. } => {
                let eof = &mut self.eof[usize::from(*stream == OutputStream::Stderr)];
                if std::mem::replace(eof, true) {
                    return Err(io::Error::other("duplicate sandbox output EOF"));
                }
            }
            SandboxEvent::ManagedReaped { .. } => {
                if self.mode != ExecutionMode::Managed || self.managed_reaped {
                    return Err(io::Error::other("unexpected managed exit receipt"));
                }
                self.managed_reaped = true;
            }
            SandboxEvent::Finished { completion, .. } => {
                let cleanup_confirmed = completion.spawned == completion.reaped;
                let managed = self.mode == ExecutionMode::Managed;
                let managed_exit_confirmed = !managed || self.managed_reaped == completion.spawned;
                let streams_finished = self.eof == [true; 2] || (managed && !completion.spawned);
                if !(cleanup_confirmed && managed_exit_confirmed && streams_finished) {
                    return Err(io::Error::other(
                        "sandbox execution terminal evidence is incomplete",
                    ));
                }
                return Ok(true);
            }
            _ => {}
        }
        Ok(false)
    }
}

pub(super) struct JobEvent {
    pub event: SandboxEvent,
    #[cfg(target_os = "linux")]
    pub fixed_input: Option<std::fs::File>,
}

pub(super) struct Job {
    pub id: ExecutionId,
    pub events: mpsc::Receiver<JobEvent>,
    pub connection: Arc<Connection>,
    _spawn: Option<tokio_util::sync::DropGuard>,
    pending_ack: Option<SandboxRequest>,
    cancel_sent: bool,
    finished: bool,
}

impl Job {
    pub fn cancel_sent(&self) -> bool {
        self.cancel_sent
    }

    pub async fn next_execution(
        &mut self,
        lifecycle: Option<&super::ShellLifecycle>,
    ) -> io::Result<JobEvent> {
        if let Some(control) = lifecycle.filter(|_| !self.cancel_sent) {
            tokio::select! {
                biased;
                _ = control.cancelled() => {
                    if let Err(error) = self.send_cancel().await {
                        // Retirement may follow an already validated terminal frame.
                        // Drain only received evidence; never wait for a failed writer.
                        return self.events.try_recv().map_err(|_| error);
                    }
                }
                frame = self.next() => return frame,
            }
        }
        self.next().await
    }

    pub async fn send_cancel(&mut self) -> io::Result<()> {
        if !self.cancel_sent {
            tokio::select! {
                biased;
                _ = self.connection.closed.cancelled() => return Err(closed()),
                sent = self.connection.out.control.send(SandboxRequest::Cancel { id: self.id }) => {
                    sent.map_err(|_| closed())?;
                    self.cancel_sent = true;
                }
            }
        }
        Ok(())
    }

    pub async fn acknowledge(&mut self, request: SandboxRequest) -> io::Result<()> {
        // The job owns acknowledgements for consumed events, including while
        // waiting for room in the control queue.
        self.pending_ack = Some(request);
        let slot = self
            .connection
            .out
            .control
            .reserve()
            .await
            .map_err(|_| closed())?;
        slot.send(self.pending_ack.take().expect("acknowledgement reserved"));
        Ok(())
    }

    pub fn finish(&mut self) {
        self.finished = true;
    }

    pub async fn next(&mut self) -> io::Result<JobEvent> {
        tokio::select! {
            biased;
            event = self.events.recv() => event.ok_or_else(closed),
            _ = self.connection.closed.cancelled() => Err(closed()),
        }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        if self.finished || self.connection.closed.is_cancelled() {
            return;
        }
        let id = self.id;
        let connection = self.connection.clone();
        let mut events = std::mem::replace(&mut self.events, mpsc::channel(1).1);
        let pending_ack = self.pending_ack.take();
        let cancel_sent = self.cancel_sent;
        self._spawn.take();
        // Keep the admitted route until terminal evidence. Drain its stream
        // credits and any attached descriptor even after the caller leaves.
        tokio::spawn(async move {
            if !cancel_sent {
                tokio::select! {
                    _ = connection.closed.cancelled() => return,
                    _ = connection.out.control.send(SandboxRequest::Cancel { id }) => {},
                }
            }
            if let Some(ack) = pending_ack {
                tokio::select! {
                    _ = connection.closed.cancelled() => return,
                    _ = connection.out.control.send(ack) => {},
                }
            }
            loop {
                let event = tokio::select! {
                    _ = connection.closed.cancelled() => return,
                    event = events.recv() => event,
                };
                match event.map(|frame| frame.event) {
                    Some(
                        SandboxEvent::Output { stream, .. }
                        | SandboxEvent::LiveOutput { stream, .. },
                    ) => {
                        tokio::select! {
                            _ = connection.closed.cancelled() => return,
                            _ = connection.out.control.send(SandboxRequest::OutputCredit { id, stream }) => {},
                        }
                    }
                    Some(SandboxEvent::InputRetired { .. }) => {
                        tokio::select! {
                            _ = connection.closed.cancelled() => return,
                            _ = connection.out.control.send(SandboxRequest::InputClosed { id }) => {},
                        }
                    }
                    Some(SandboxEvent::Finished { .. }) | None => return,
                    _ => {}
                }
            }
        });
    }
}

impl Connection {
    pub(super) fn native_observation(&self) -> Option<NativeProviderObservation> {
        let native = self
            .native
            .as_ref()?
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        (!self.closed.is_cancelled()).then(|| native.clone())
    }

    fn record_terminal(&self, mode: ExecutionMode, completion: TerminalObservation) {
        let Some(native) = &self.native else { return };
        let mut native = native.lock().unwrap_or_else(|error| error.into_inner());
        if !self.closed.is_cancelled() {
            if let Some(observation) = native.modes.iter_mut().find(|entry| entry.mode == mode) {
                observation.last_terminal = Some(completion);
            }
        }
    }

    fn retire(&self) {
        self.retire_with(|| ());
    }

    fn retire_with(&self, on_contention: impl FnOnce()) {
        // Serialize retirement with Git card publication and actual pipe writes.
        // Failed descriptor and packet sends already hold this same lock.
        use std::sync::TryLockError;
        let mut jobs = match self.jobs.try_lock() {
            Ok(guard) => guard,
            Err(TryLockError::Poisoned(error)) => error.into_inner(),
            Err(TryLockError::WouldBlock) => {
                on_contention();
                self.jobs.lock().unwrap_or_else(|error| error.into_inner())
            }
        };
        self.closed.cancel();
        self.capacity.close();
        jobs.clear();
    }

    pub async fn execute<A>(
        self: &Arc<Self>,
        mut plan: ExecutionPlan,
        deadline: Instant,
        #[cfg(target_os = "linux")] workspace: Option<&std::fs::File>,
        admit: impl FnOnce(&ExecutionPlan) -> Result<A, SandboxError>,
    ) -> Result<Job, SandboxError> {
        enum Dispatch<'a> {
            Queued(mpsc::Permit<'a, SandboxRequest>),
            #[cfg(unix)]
            Direct(tokio::sync::MutexGuard<'a, Wire>),
        }
        let admission_started = Instant::now();
        let source = crate::sandbox::context::shell_submission();
        // Admission can wait for capacity without holding the sequence lock or
        // reserving transport queue space needed by Cancel and Stop.
        let reserve = || async {
            let capacity = self
                .capacity
                .clone()
                .acquire_owned()
                .await
                .map_err(|_| closed())?;
            let sequence = self.sequence.lock().await;
            #[cfg(unix)]
            if source.is_some() {
                if let Some(writer) = &self.writer {
                    // Earlier queued launches must reach the wire in sequence order.
                    loop {
                        let wire = writer.lock().await;
                        if wire.launched == *sequence {
                            return Ok((capacity, sequence, Dispatch::Direct(wire)));
                        }
                        // The sequence lock admits one waiter. notify_one retains a wake
                        // even if the writer runs before the waiter is first polled.
                        let advanced = wire.advanced.clone();
                        drop(wire);
                        advanced.notified().await;
                    }
                }
            }
            let send = self.out.control.reserve().await.map_err(|_| closed())?;
            Ok::<_, io::Error>((capacity, sequence, Dispatch::Queued(send)))
        };
        let admission = async {
            use futures::FutureExt;
            let Some(panel) = source
                .as_deref()
                .filter(|source| source.is_panel_submission())
            else {
                return reserve()
                    .await
                    .map(|slot| (slot, None))
                    .map_err(execution_error);
            };
            // Neither the account queue nor the wire may be held while waiting for
            // the other. Only reservations can be retried, before live submission.
            let turn = || async {
                crate::sandbox::context::panel_shell_turn(Some(panel), deadline, &self.closed)
                    .await
                    .map_err(|_| {
                        if self.closed.is_cancelled() {
                            execution_error(closed())
                        } else {
                            admission_timeout(admission_started)
                        }
                    })
            };
            loop {
                let mut slot = std::pin::pin!(reserve());
                let permit = turn().await?;
                if let Some(result) = slot.as_mut().now_or_never() {
                    return Ok((result.map_err(execution_error)?, permit));
                }
                drop(permit);
                let ready = slot.await.map_err(execution_error)?;
                if let Some(result) = turn().now_or_never() {
                    return Ok((ready, result?));
                }
            }
        };
        let ((capacity, mut sequence, send), _turn) = tokio::select! {
            biased;
            _ = self.closed.cancelled() => return Err(execution_error(closed())),
            result = time::timeout_at(deadline, admission) => result
                .map_err(|_| admission_timeout(admission_started))??,
        };
        // Windows Panel commands commit at queue admission under the live guard.
        // Messaging channels additionally require a native spawn acknowledgement.
        let guarded = source
            .as_ref()
            .is_some_and(|guard| !cfg!(windows) || !guard.is_panel_submission());
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        let launch = source
            .map(spawn::Rendezvous::open)
            .transpose()
            .map_err(execution_error)?;
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        if guarded {
            return Err(SandboxError::CapabilityDenied {
                reason: "live Shell spawn confirmation unavailable".into(),
            });
        }
        // No transport wait may intervene between Core path revalidation and dispatch.
        crate::sandbox::context::with_shell_submission(|| {
            let _admission = admit(&plan)?;
            let next = sequence
                .checked_add(1)
                .ok_or_else(|| execution_error("sandbox execution sequence exhausted"))?;
            let id = ExecutionId {
                generation: self.generation,
                sequence: next,
            };
            let (events, events_rx) = mpsc::channel(8);
            let mut jobs = self.jobs.lock().unwrap_or_else(|error| error.into_inner());
            if self.closed.is_cancelled() {
                return Err(execution_error(closed()));
            }
            plan.timeout = deadline.saturating_duration_since(Instant::now());
            if plan.timeout.is_zero() {
                return Err(admission_timeout(admission_started));
            }
            plan.expires_at = std::time::SystemTime::now()
                .checked_add(plan.timeout)
                .ok_or_else(|| execution_error("sandbox execution deadline is out of range"))?;
            let mode = plan.mode;
            let plan = Box::new(plan);
            let frame = if guarded {
                SandboxRequest::ExecuteOnReady { id, plan }
            } else {
                SandboxRequest::Execute { id, plan }
            };
            #[cfg(unix)]
            let packet = match &send {
                Dispatch::Direct(wire) => {
                    let packet =
                        aleph_sandbox_provider_ipc::packet(&frame).map_err(execution_error)?;
                    wire.check_packet(packet.len()).map_err(execution_error)?;
                    packet
                }
                Dispatch::Queued(_) => Vec::new(),
            };
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            if let Some(endpoint) = &launch {
                endpoint.attach(self, id).map_err(execution_error)?;
            }
            #[cfg(target_os = "linux")]
            if let Some(workspace) = workspace {
                use aleph_sandbox_provider_ipc::workspace_fd::RecordKind;
                self.descriptors
                    .send(RecordKind::Workspace, id, workspace)
                    .map_err(|error| {
                        if guarded {
                            self.closed.cancel();
                        }
                        execution_error(error)
                    })?;
            }
            // The jobs lock excludes the reader until the successful send is recorded.
            match send {
                Dispatch::Queued(slot) => slot.send(frame),
                #[cfg(unix)]
                Dispatch::Direct(mut wire) => {
                    self.submit_packet(&mut wire, &packet).map_err(|_| {
                        // A descriptor cannot be reused for a different launch.
                        if guarded {
                            self.closed.cancel();
                        }
                        #[cfg(target_os = "linux")]
                        if workspace.is_some() {
                            self.closed.cancel();
                        }
                        execution_error("sandbox launch was not confirmed, do not replay")
                    })?;
                    wire.launched = next;
                }
            }
            jobs.insert(
                id,
                JobRoute {
                    events,
                    mode,
                    eof: [false; 2],
                    managed_reaped: false,
                    terminal: None,
                    _capacity: capacity,
                },
            );
            *sequence = next;
            Ok(Job {
                id,
                events: events_rx,
                connection: self.clone(),
                #[cfg(any(target_os = "linux", target_os = "macos"))]
                _spawn: launch.map(|endpoint| endpoint.start(self, id, deadline)),
                #[cfg(not(any(target_os = "linux", target_os = "macos")))]
                _spawn: None,
                pending_ack: None,
                cancel_sent: false,
                finished: false,
            })
        })
        .ok_or_else(|| SandboxError::CapabilityDenied {
            reason: "Shell request source is no longer authorized".into(),
        })?
    }

    fn route(&self, event: SandboxEvent) -> io::Result<()> {
        let id = match &event {
            SandboxEvent::Ready { id, .. }
            | SandboxEvent::TerminalState { id, .. }
            | SandboxEvent::InputRetired { id }
            | SandboxEvent::LiveOutput { id, .. }
            | SandboxEvent::LivePid { id, .. }
            | SandboxEvent::StdinCredit { id }
            | SandboxEvent::Output { id, .. }
            | SandboxEvent::OutputEof { id, .. }
            | SandboxEvent::ManagedReaped { id, .. }
            | SandboxEvent::Finished { id, .. } => *id,
            _ => return Err(io::Error::other("unexpected sandbox provider event")),
        };
        if id.generation != self.generation || id.sequence == 0 {
            return Err(io::Error::other(
                "sandbox event generation or sequence mismatch",
            ));
        }
        let mut jobs = self.jobs.lock().unwrap_or_else(|error| error.into_inner());
        let Some(job) = jobs.get_mut(&id) else {
            return Ok(());
        };
        let mode = job.mode;
        let terminal = job.record(&event)?;
        let finished = match &event {
            SandboxEvent::Finished { completion, .. } => {
                if let Some(native) = completion.native {
                    let matching_platform = match native {
                        NativeExecutionEvidence::LinuxLandlock(_) => cfg!(target_os = "linux"),
                        NativeExecutionEvidence::WindowsLauncherJobAssigned => cfg!(windows),
                    };
                    if self.native.is_none()
                        || !completion.spawned
                        || !matching_platform
                        || !matches!(
                            mode,
                            ExecutionMode::Foreground | ExecutionMode::ControlledShell
                        )
                    {
                        return Err(io::Error::other(
                            "unexpected sandbox native execution evidence",
                        ));
                    }
                }
                self.native
                    .as_ref()
                    .map(|_| TerminalObservation::from(completion))
            }
            _ => None,
        };
        #[cfg(target_os = "linux")]
        let fixed_input = if job.mode == ExecutionMode::FixedJsonl
            && matches!(&event, SandboxEvent::Ready { .. })
        {
            use aleph_sandbox_provider_ipc::workspace_fd::RecordKind;
            Some(self.descriptors.receive(RecordKind::FixedStdin, id)?)
        } else {
            None
        };
        {
            let delivery = match job.events.try_reserve() {
                Ok(permit) => Some(permit),
                Err(mpsc::error::TrySendError::Closed(_)) => None,
                Err(mpsc::error::TrySendError::Full(_)) => {
                    return Err(io::Error::other(
                        "sandbox provider exceeded per-execution credit",
                    ));
                }
            };
            if let Some(finished) = finished {
                self.record_terminal(mode, finished);
            }
            if let Some(permit) = delivery {
                permit.send(JobEvent {
                    event,
                    #[cfg(target_os = "linux")]
                    fixed_input,
                });
            }
        }
        if terminal {
            jobs.remove(&id);
        }
        Ok(())
    }
}

#[derive(Clone)]
pub(super) enum Launcher {
    Installed,
    #[cfg(all(test, target_os = "macos"))]
    FixtureInstallation(std::path::PathBuf),
    #[cfg(test)]
    Test(Arc<dyn Fn(u64, &str) -> io::Result<std::path::PathBuf> + Send + Sync>),
    #[cfg(test)]
    ProbeFixture {
        protocol: u16,
        native: Option<NativePreflight>,
    },
}

#[derive(Debug)]
pub(super) struct TransportFailure {
    pub message: String,
    pub retryable_startup: bool,
}

pub(super) async fn serve(
    generation: u64,
    config: aleph_sandbox_provider_ipc::config::NativeSandboxConfig,
    stop: CancellationToken,
    ready: oneshot::Sender<Result<Arc<Connection>, String>>,
    launcher: Launcher,
    revision: Option<String>,
    prepared: Option<LaunchTarget>,
) -> Result<(), TransportFailure> {
    let target = match prepared {
        Some(target) => Ok(target),
        None => prepare(generation, launcher, revision.clone(), &stop).await,
    };
    if stop.is_cancelled() {
        let _ = ready.send(Err(
            "sandbox provider closed during artifact verification".into()
        ));
        return Ok(());
    }
    let (target, mut child) =
        match target.and_then(|target| spawn(generation, &target).map(|child| (target, child))) {
            Ok(spawned) => spawned,
            Err(error) => {
                let message = error.to_string();
                let _ = ready.send(Err(message.clone()));
                return Err(TransportFailure {
                    message,
                    retryable_startup: true,
                });
            }
        };
    tokio::spawn(drain_stderr(
        generation,
        child.process.stderr.take().expect("piped sandbox stderr"),
    ));
    let mut reader = child.process.stdout.take().expect("piped sandbox stdout");
    let mut writer = child.process.stdin.take().expect("piped sandbox stdin");
    let handshake = tokio::select! {
        biased;
        _ = stop.cancelled() => Err(io::Error::new(io::ErrorKind::Interrupted, "sandbox provider closed during startup")),
        result = handshake(&mut reader, &mut writer, generation, config) => result,
    };
    let (native, terminal_adapters) = match handshake {
        Ok(native) => native,
        Err(error) => {
            drop(writer);
            let cleanup = reap(&mut child.process, true).await;
            let message = match &cleanup {
                Ok(()) => error.to_string(),
                Err(cleanup) => format!("{error}; provider cleanup: {cleanup}"),
            };
            let _ = ready.send(Err(message.clone()));
            return if stop.is_cancelled() && cleanup.is_ok() {
                Ok(())
            } else {
                Err(TransportFailure {
                    message,
                    retryable_startup: cleanup.is_ok(),
                })
            };
        }
    };

    let (out, mut frames) = outbound();
    let wire = Arc::new(tokio::sync::Mutex::new(Wire {
        stdin: writer,
        launched: 0,
        advanced: Default::default(),
    }));
    let connection = Arc::new(Connection {
        generation,
        writer: Some(wire.clone()),
        revision: match &target {
            LaunchTarget::Installed(installed) => installed.revision.clone(),
            #[cfg(test)]
            LaunchTarget::Test(_) => revision.unwrap_or_else(|| "bundled".into()),
        },
        #[cfg(test)]
        pid: child.process.id().expect("spawned provider PID"),
        out,
        sequence: Default::default(),
        capacity: Arc::new(Semaphore::new(MAX_IN_FLIGHT_JOBS)),
        jobs: Default::default(),
        native: native.map(|native| Mutex::new(NativeProviderObservation::new(generation, native))),
        terminal_adapters,
        closed: CancellationToken::new(),
        cleanup_confirmed: CancellationToken::new(),
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        descriptors: child.descriptors,
    });
    let mut writer_task = tokio::spawn(async move {
        while let Some(frame) = frames.receive().await {
            let mut wire = wire.lock().await;
            write_frame(&mut wire.stdin, &frame).await?;
            if let SandboxRequest::Execute { id, .. } = frame {
                wire.launched = id.sequence;
                wire.advanced.notify_one();
            }
        }
        Ok::<_, io::Error>(())
    });
    let (stopped, mut stopped_rx) = oneshot::channel();
    let mut reader_task = tokio::spawn({
        let connection = connection.clone();
        async move {
            loop {
                match read_frame::<_, SandboxEvent>(&mut reader).await? {
                    Some(SandboxEvent::Stopped {
                        generation: reported,
                    }) if reported == generation => {
                        let _ = stopped.send(());
                        return Ok::<(), io::Error>(());
                    }
                    Some(event) => connection.route(event)?,
                    None => return Err(closed()),
                }
            }
        }
    });
    let _ = ready.send(Ok(connection.clone()));
    let outcome = tokio::select! {
        biased;
        _ = stop.cancelled() => {
            let receipt = time::timeout(STOP_WAIT, async {
                connection.out.control.send(SandboxRequest::Stop { generation }).await.map_err(|_| closed())?;
                (&mut stopped_rx).await.map_err(|_| closed())
            }).await;
            match receipt {
                Ok(Ok(())) => Ok(()),
                _ => Err("sandbox provider did not confirm scope cleanup".to_owned()),
            }
        }
        _ = connection.closed.cancelled() => Err("sandbox provider write was incomplete".to_owned()),
        result = &mut reader_task => Err(format!("sandbox provider reader disconnected: {result:?}")),
        result = &mut writer_task => Err(format!("sandbox provider writer disconnected: {result:?}")),
    };
    if outcome.is_ok() {
        connection.cleanup_confirmed.cancel();
    }
    connection.retire();
    reader_task.abort();
    writer_task.abort();
    let reaped = reap(&mut child.process, false).await;
    outcome.and(reaped).map_err(|message| TransportFailure {
        message,
        retryable_startup: false,
    })
}

async fn prepare(
    generation: u64,
    launcher: Launcher,
    revision: Option<String>,
    stop: &CancellationToken,
) -> io::Result<LaunchTarget> {
    tokio::select! {
        biased;
        _ = stop.cancelled() => Err(io::Error::new(io::ErrorKind::Interrupted, "sandbox provider admission closed")),
        result = tokio::task::spawn_blocking(move || LaunchTarget::prepare(generation, launcher, revision.as_deref())) => {
            result.map_err(io::Error::other)?
        }
    }
}

async fn handshake(
    reader: &mut (impl tokio::io::AsyncRead + Unpin),
    writer: &mut (impl tokio::io::AsyncWrite + Unpin),
    generation: u64,
    config: aleph_sandbox_provider_ipc::config::NativeSandboxConfig,
) -> io::Result<(Option<NativePreflight>, Vec<TerminalAdapter>)> {
    let hello = time::timeout(HELLO_WAIT, read_frame::<_, SandboxEvent>(reader))
        .await
        .map_err(io::Error::other)??;
    let (observations, offered) = match hello {
        Some(SandboxEvent::Hello {
            provider,
            protocol,
            generation: reported,
            modes,
            observations,
            terminal_adapters,
        }) if provider == PROVIDER_ID
            && protocol == PROTOCOL_VERSION
            && reported == generation
            && modes == execution_modes() =>
        {
            (observations, terminal_adapters)
        }
        _ => {
            return Err(io::Error::other(
                "sandbox provider identity, protocol, generation or modes mismatch",
            ))
        }
    };
    time::timeout(CONFIG_WAIT, async {
        write_frame(writer, &SandboxRequest::Configure { generation, config }).await?;
        match read_frame::<_, SandboxEvent>(reader).await? {
            Some(SandboxEvent::Configured {
                generation: reported,
                native,
            }) if reported == generation && valid_preflight(observations, native.as_ref()) => {
                let verified = cfg!(all(
                    debug_assertions,
                    any(target_os = "linux", target_os = "macos")
                )) && offered.contains(&TerminalAdapter::GitObjectType)
                    && native.as_ref().is_some_and(|native| {
                        native.modes.iter().any(|mode| {
                            mode.mode == ExecutionMode::GitObjectType
                                && mode.outcome == PreflightOutcome::PreconditionsChecked
                        })
                    });
                let adapters = verified
                    .then_some(TerminalAdapter::GitObjectType)
                    .into_iter()
                    .collect();
                Ok((native, adapters))
            }
            _ => Err(io::Error::other(
                "sandbox provider configuration receipt mismatch",
            )),
        }
    })
    .await
    .map_err(io::Error::other)?
}

fn valid_preflight(version: Option<ObservationVersion>, native: Option<&NativePreflight>) -> bool {
    match (version, native) {
        (None, None) => true,
        (Some(ObservationVersion::V1), Some(native)) => {
            native.platform == aleph_sandbox_provider_ipc::platform::sandbox_platform()
                && native
                    .modes
                    .iter()
                    .map(|entry| entry.mode)
                    .eq(execution_modes().iter().copied())
        }
        _ => false,
    }
}

pub(super) async fn probe(
    launcher: Launcher,
    revision: Option<String>,
    config: aleph_sandbox_provider_ipc::config::NativeSandboxConfig,
    shutdown: &CancellationToken,
) -> Result<(LaunchTarget, Option<NativePreflight>), String> {
    // Generation zero belongs to the probe connection only. It has no job
    // routes or lifecycle handle and cannot obtain a serving generation.
    let generation = 0;
    #[cfg(test)]
    if let Launcher::ProbeFixture { protocol, native } = launcher {
        let (mut fixture, mut reader) = tokio::io::duplex(1024);
        write_frame(
            &mut fixture,
            &SandboxEvent::Hello {
                provider: PROVIDER_ID.to_owned(),
                protocol,
                generation,
                modes: execution_modes().to_vec(),
                terminal_adapters: Vec::new(),
                observations: native.as_ref().map(|_| ObservationVersion::V1),
            },
        )
        .await
        .unwrap();
        write_frame(
            &mut fixture,
            &SandboxEvent::Configured { generation, native },
        )
        .await
        .unwrap();
        let (native, _) = handshake(&mut reader, &mut tokio::io::sink(), generation, config)
            .await
            .map_err(|error| error.to_string())?;
        return Ok((LaunchTarget::Test(Default::default()), native));
    }
    let target = prepare(generation, launcher, revision, shutdown)
        .await
        .map_err(|error| error.to_string())?;
    if shutdown.is_cancelled() {
        return Err("sandbox provider admission closed".into());
    }
    let mut child = spawn(generation, &target).map_err(|error| error.to_string())?;
    tokio::spawn(drain_stderr(
        generation,
        child.process.stderr.take().expect("piped sandbox stderr"),
    ));
    let mut reader = child.process.stdout.take().expect("piped sandbox stdout");
    let mut writer = child.process.stdin.take().expect("piped sandbox stdin");
    let result = tokio::select! {
        biased;
        _ = shutdown.cancelled() => Err(io::Error::new(io::ErrorKind::Interrupted, "sandbox provider admission closed")),
        result = async {
            let (native,_) = handshake(&mut reader, &mut writer, generation, config).await?;
            time::timeout(STOP_WAIT, async {
                write_frame(&mut writer, &SandboxRequest::Stop { generation }).await?;
                match read_frame::<_, SandboxEvent>(&mut reader).await? {
                    Some(SandboxEvent::Stopped { generation: reported }) if reported == generation => Ok(native),
                    _ => Err(io::Error::other("sandbox provider probe did not confirm stop")),
                }
            }).await.map_err(io::Error::other)?
        } => result,
    };
    drop(writer);
    let reaped = reap(&mut child.process, result.is_err()).await;
    match (result, reaped) {
        (Ok(native), Ok(())) => Ok((target, native)),
        (Ok(_), Err(cleanup)) => Err(cleanup),
        (Err(error), Ok(())) => Err(error.to_string()),
        (Err(error), Err(cleanup)) => Err(format!("{error}; provider probe cleanup: {cleanup}")),
    }
}

struct Spawned {
    process: Child,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    descriptors: aleph_sandbox_provider_ipc::workspace_fd::DescriptorSocket,
}

pub(super) enum LaunchTarget {
    Installed(InstalledTerminalProvider),
    #[cfg(test)]
    Test(std::path::PathBuf),
}

impl LaunchTarget {
    fn prepare(_generation: u64, launcher: Launcher, revision: Option<&str>) -> io::Result<Self> {
        match launcher {
            Launcher::Installed => {
                let server = std::env::current_exe()?;
                resolve_sandbox_provider(&server, revision)
                    .map(Self::Installed)
                    .map_err(io::Error::other)
            }
            #[cfg(all(test, target_os = "macos"))]
            Launcher::FixtureInstallation(server) => resolve_sandbox_provider(&server, revision)
                .map(Self::Installed)
                .map_err(io::Error::other),
            #[cfg(test)]
            Launcher::Test(path) => {
                path(_generation, revision.unwrap_or("bundled")).map(Self::Test)
            }
            #[cfg(test)]
            Launcher::ProbeFixture { .. } => unreachable!("probe fixture cannot serve execution"),
        }
    }
}

fn spawn(generation: u64, target: &LaunchTarget) -> io::Result<Spawned> {
    let path = match target {
        LaunchTarget::Installed(installed) => &installed.executable,
        #[cfg(test)]
        LaunchTarget::Test(path) => path,
    };
    let mut command = Command::new(path);
    command.args(["serve", &generation.to_string()]);
    command.env(OBSERVATIONS_ENV, ObservationVersion::V1_ENV_VALUE);
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    command.process_group(0);
    #[cfg(windows)]
    command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NEW_PROCESS_GROUP);
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let (descriptors, child_socket) = {
        use aleph_sandbox_provider_ipc::workspace_fd::{set_close_on_exec, DescriptorSocket};
        use std::os::fd::AsRawFd;
        let (parent, child) = DescriptorSocket::pair()?;
        let fd = child.as_fd().as_raw_fd();
        command.arg(fd.to_string());
        // SAFETY: only fcntl on the child's endpoint runs between fork and exec.
        unsafe {
            command.pre_exec(move || {
                use std::os::fd::BorrowedFd;
                set_close_on_exec(BorrowedFd::borrow_raw(fd), false)
            });
        }
        (parent, child)
    };
    match target {
        LaunchTarget::Installed(installed) => installed.revalidate().map_err(io::Error::other)?,
        #[cfg(test)]
        LaunchTarget::Test(_) => {}
    }
    let process = command.spawn()?;
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    drop(child_socket);
    Ok(Spawned {
        process,
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        descriptors,
    })
}

async fn drain_stderr(generation: u64, mut stderr: tokio::process::ChildStderr) {
    let mut buffer = [0; 4096];
    let mut pending = Vec::with_capacity(buffer.len());
    loop {
        match stderr.read(&mut buffer).await {
            Ok(0) | Err(_) => break,
            Ok(count) => {
                for &byte in &buffer[..count] {
                    if byte != b'\n' {
                        pending.push(byte);
                    }
                    if byte == b'\n' || pending.len() == buffer.len() {
                        if !pending.is_empty() {
                            tracing::warn!(generation, diagnostic = %String::from_utf8_lossy(&pending).trim_end(), "sandbox provider stderr");
                            pending.clear();
                        }
                    }
                }
            }
        }
    }
    if !pending.is_empty() {
        tracing::warn!(generation, diagnostic = %String::from_utf8_lossy(&pending).trim_end(), "sandbox provider stderr");
    }
}

async fn reap(child: &mut Child, kill: bool) -> Result<(), String> {
    if kill {
        let _ = child.start_kill();
    }
    match time::timeout(CHILD_WAIT, child.wait()).await {
        Ok(Ok(status)) if kill || status.success() => Ok(()),
        Ok(Ok(status)) => Err(format!("sandbox provider exited with {status}")),
        Ok(Err(error)) => Err(error.to_string()),
        Err(_) => {
            let _ = child.start_kill();
            let _ = time::timeout(CHILD_WAIT, child.wait()).await;
            Err("sandbox provider exit was not confirmed within the cleanup deadline".into())
        }
    }
}

fn closed() -> io::Error {
    io::Error::new(
        io::ErrorKind::BrokenPipe,
        "sandbox provider connection closed",
    )
}

fn admission_timeout(started: Instant) -> SandboxError {
    SandboxError::Timeout {
        elapsed_ms: started.elapsed().as_millis().try_into().unwrap_or(u64::MAX),
        partial_stdout: Vec::new(),
        partial_stderr: Vec::new(),
        drain_incomplete: false,
    }
}

#[cfg(test)]
pub(super) fn test_connection(
    generation: u64,
) -> (
    Arc<Connection>,
    aleph_sandbox_provider_ipc::queue::Frames<SandboxRequest>,
) {
    let (out, frames) = outbound();
    let connection = Arc::new(Connection {
        generation,
        revision: "bundled".into(),
        pid: 0,
        writer: None,
        out,
        sequence: Default::default(),
        capacity: Arc::new(Semaphore::new(MAX_IN_FLIGHT_JOBS)),
        jobs: Default::default(),
        terminal_adapters: Vec::new(),
        native: Some(Mutex::new(NativeProviderObservation::new(
            generation,
            preflight_fixture(aleph_sandbox_provider_ipc::PreflightOutcome::Unknown),
        ))),
        closed: CancellationToken::new(),
        cleanup_confirmed: CancellationToken::new(),
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        descriptors: aleph_sandbox_provider_ipc::workspace_fd::DescriptorSocket::pair()
            .unwrap()
            .0,
    });
    (connection, frames)
}

#[cfg(test)]
pub(super) fn preflight_fixture(
    outcome: aleph_sandbox_provider_ipc::PreflightOutcome,
) -> NativePreflight {
    NativePreflight {
        platform: aleph_sandbox_provider_ipc::platform::sandbox_platform().into(),
        modes: execution_modes()
            .iter()
            .map(|&mode| aleph_sandbox_provider_ipc::ModePreflight { mode, outcome })
            .collect(),
    }
}

#[cfg(test)]
pub(super) async fn connected_test_job() -> (
    Job,
    aleph_sandbox_provider_ipc::queue::Frames<SandboxRequest>,
) {
    let (connection, frames) = test_connection(1);
    let id = ExecutionId {
        generation: 1,
        sequence: 1,
    };
    let (events, receiver) = mpsc::channel(8);
    connection.jobs.lock().unwrap().insert(
        id,
        JobRoute {
            events,
            mode: ExecutionMode::Managed,
            eof: [false; 2],
            managed_reaped: false,
            terminal: None,
            _capacity: connection.capacity.clone().try_acquire_owned().unwrap(),
        },
    );
    (
        Job {
            id,
            connection,
            events: receiver,
            _spawn: None,
            pending_ack: None,
            cancel_sent: false,
            finished: false,
        },
        frames,
    )
}

#[cfg(test)]
impl Connection {
    pub(super) fn publication_holds_jobs(&self) -> bool {
        matches!(
            self.jobs.try_lock(),
            Err(std::sync::TryLockError::WouldBlock)
        )
    }

    pub(super) fn receive_test_event(&self, event: SandboxEvent) -> io::Result<()> {
        let result = self.route(event);
        if result.is_err() {
            self.retire();
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aleph_sandbox_provider_ipc::{
        read_frame, ApprovedRoot, Completion, StdinMode, QUEUE_FRAMES,
    };
    use std::{
        future::{poll_fn, Future},
        task::Poll,
    };

    #[tokio::test]
    async fn shell_policy_terminal_requires_offer_and_native_preflight() {
        for (offer, outcome) in [
            (false, PreflightOutcome::PreconditionsChecked),
            (true, PreflightOutcome::Unknown),
            (true, PreflightOutcome::PreconditionsChecked),
        ] {
            let mut wire = Vec::new();
            write_frame(
                &mut wire,
                &SandboxEvent::Hello {
                    provider: PROVIDER_ID.to_owned(),
                    protocol: PROTOCOL_VERSION,
                    generation: 7,
                    modes: execution_modes().to_vec(),
                    observations: Some(ObservationVersion::V1),
                    terminal_adapters: if offer {
                        vec![
                            TerminalAdapter::GitObjectType,
                            TerminalAdapter::DialogueFixture,
                        ]
                    } else {
                        Vec::new()
                    },
                },
            )
            .await
            .unwrap();
            write_frame(
                &mut wire,
                &SandboxEvent::Configured {
                    generation: 7,
                    native: Some(preflight_fixture(outcome)),
                },
            )
            .await
            .unwrap();
            let (_, adapters) = handshake(
                &mut &wire[..],
                &mut tokio::io::sink(),
                7,
                Default::default(),
            )
            .await
            .unwrap();
            if cfg!(all(
                debug_assertions,
                any(target_os = "linux", target_os = "macos")
            )) && offer
                && outcome == PreflightOutcome::PreconditionsChecked
            {
                assert_eq!(adapters, [TerminalAdapter::GitObjectType]);
            } else {
                assert!(adapters.is_empty());
            }
        }
    }

    #[tokio::test]
    async fn shell_policy_terminal_protected_transition_invalidates_live_binding() {
        let (job, _requests) = connected_test_job().await;
        let mut jobs = job.connection.jobs.lock().unwrap();
        let route = jobs.get_mut(&job.id).unwrap();
        let binding = TerminalBinding {
            consumer: 1,
            generation: 1,
            sequence: 1,
        };
        let state = TerminalState::GitObjectType {
            object_id_hex_len: 40,
        };
        let writable = SandboxEvent::TerminalState {
            id: job.id,
            binding,
            state,
        };
        assert!(route.record(&writable).is_err());
        route.terminal = Some(TerminalRoute::default());
        route.record(&writable).unwrap();
        let approved = route.terminal.as_ref().unwrap().current;
        route
            .record(&SandboxEvent::TerminalState {
                id: job.id,
                binding: TerminalBinding {
                    sequence: 2,
                    ..binding
                },
                state: TerminalState::Protected,
            })
            .unwrap();
        assert_ne!(approved, route.terminal.as_ref().unwrap().current);
        assert!(route.record(&writable).is_err());
        assert!(matches!(
            route.terminal.as_ref().unwrap().current,
            Some((_, TerminalState::Protected))
        ));
    }

    #[test]
    fn bash_interaction_retirement_cannot_cross_card_publication() {
        let (connection, _frames) = test_connection(1);
        let guard = connection.jobs.lock().unwrap();
        let (started, ready) = std::sync::mpsc::sync_channel(0);
        let closing = connection.clone();
        let retirement = std::thread::spawn(move || {
            closing.retire_with(|| started.send(()).unwrap());
        });
        ready.recv_timeout(Duration::from_secs(3)).unwrap();
        assert!(!connection.closed.is_cancelled());
        drop(guard);
        retirement.join().unwrap();
        assert!(connection.closed.is_cancelled());
    }

    #[test]
    fn bash_interaction_poisoned_jobs_retire_without_relocking() {
        let (connection, _frames) = test_connection(1);
        let corrupted = connection.clone();
        let poison = std::thread::spawn(move || {
            let _guard = corrupted.jobs.lock().unwrap();
            panic!("simulate interrupted job routing");
        });
        assert!(poison.join().is_err());
        assert!(connection.jobs.is_poisoned());
        connection.retire_with(|| panic!("poisoned guard mistaken for contention"));
        assert!(connection.closed.is_cancelled());
        assert!(connection.capacity.is_closed());
    }

    #[tokio::test]
    async fn old_git_writer_protocol_is_rejected_before_configuration() {
        for protocol in [3, 4] {
            let mut wire = Vec::new();
            let hello = serde_json::json!({
                "event": "hello", "provider": PROVIDER_ID, "protocol": protocol,
                "generation": 7, "modes": execution_modes(),
            });
            write_frame(&mut wire, &hello).await.unwrap();
            let mut sent = Vec::new();
            assert!(handshake(&mut &wire[..], &mut sent, 7, Default::default())
                .await
                .is_err());
            assert!(sent.is_empty());
        }
    }

    #[tokio::test]
    async fn configured_observation_requires_negotiated_complete_mode_set() {
        use serde_json::{json, Value};

        async fn accepts(
            observations: Option<&str>,
            generation: u64,
            native: Option<Value>,
        ) -> bool {
            let mut hello = json!({
                "event": "hello", "provider": PROVIDER_ID, "protocol": PROTOCOL_VERSION,
                "generation": 7, "modes": execution_modes(),
            });
            if let Some(observations) = observations {
                hello["observations"] = json!(observations);
            }
            let mut configured = json!({"event": "configured", "generation": generation});
            if let Some(native) = native {
                configured["native"] = native;
            }
            let mut wire = Vec::new();
            write_frame(&mut wire, &hello).await.unwrap();
            write_frame(&mut wire, &configured).await.unwrap();
            handshake(
                &mut &wire[..],
                &mut tokio::io::sink(),
                7,
                Default::default(),
            )
            .await
            .is_ok()
        }

        let modes: Vec<_> = execution_modes()
            .iter()
            .map(|mode| json!({"mode": mode, "outcome": {"state": "unknown"}}))
            .collect();
        let valid = json!({
            "platform": aleph_sandbox_provider_ipc::platform::sandbox_platform(), "modes": modes,
        });
        assert!(accepts(None, 7, None).await);
        assert!(accepts(Some("v1"), 7, Some(valid.clone())).await);
        assert!(!accepts(Some("future"), 7, Some(valid.clone())).await);
        assert!(!accepts(Some("v1"), 7, None).await);
        assert!(!accepts(None, 7, Some(valid.clone())).await);
        assert!(!accepts(Some("v1"), 8, Some(valid.clone())).await);
        let mut wrong_platform = valid.clone();
        wrong_platform["platform"] = json!("other/platform");
        assert!(!accepts(Some("v1"), 7, Some(wrong_platform)).await);
        let mut missing = valid.clone();
        missing["modes"].as_array_mut().unwrap().pop();
        assert!(!accepts(Some("v1"), 7, Some(missing)).await);
        let mut duplicate = valid;
        duplicate["modes"][1] = duplicate["modes"][0].clone();
        assert!(!accepts(Some("v1"), 7, Some(duplicate)).await);
    }

    #[tokio::test]
    async fn native_observation_only_records_valid_sanitized_terminals() {
        use aleph_sandbox_provider_ipc::ExecutionFailure;

        let (connection, _frames) = test_connection(7);
        let deadline = Instant::now() + Duration::from_secs(5);
        let job = submit(&connection, deadline, || Ok(())).await.unwrap();
        let finished = |id| SandboxEvent::Finished {
            id,
            completion: Completion {
                error: Some(ExecutionFailure::UnsupportedPolicy {
                    feature: "private-feature".into(),
                    reason: "private-path".into(),
                }),
                ..Completion::default()
            },
        };
        assert!(connection.route(finished(job.id)).is_err());
        assert!(connection
            .route(finished(ExecutionId {
                generation: 8,
                ..job.id
            }))
            .is_err());
        assert!(connection
            .native_observation()
            .unwrap()
            .modes
            .iter()
            .all(|mode| mode.last_terminal.is_none()));
        for stream in [OutputStream::Stdout, OutputStream::Stderr] {
            connection
                .route(SandboxEvent::OutputEof { id: job.id, stream })
                .unwrap();
        }
        connection.route(finished(job.id)).unwrap();
        let native = serde_json::to_value(connection.native_observation().unwrap()).unwrap();
        let modes = native["modes"].as_array().unwrap();
        let terminals: Vec<_> = modes
            .iter()
            .filter_map(|mode| mode.get("last_terminal"))
            .collect();
        assert_eq!(
            terminals,
            vec![&serde_json::json!({
                "spawned": false, "reaped": false, "failure": "unsupported_policy",
            })]
        );
        connection.retire();
        assert!(connection.native_observation().is_none());
    }

    fn fixed_plan(mode: ExecutionMode) -> ExecutionPlan {
        ExecutionPlan {
            mode,
            capabilities: crate::sandbox::SandboxCapabilities::strict(),
            root: ApprovedRoot {
                policy_root: ".".into(),
                cwd: ".".into(),
                #[cfg(target_os = "linux")]
                fixed_identity: None,
            },
            program: "fixture".into(),
            args: Vec::new(),
            env: Default::default(),
            stdin: StdinMode::None,
            stdin_bytes: 0,
            timeout: Duration::from_secs(5),
            expires_at: std::time::SystemTime::now(),
            max_output_bytes: 0,
            live_output: false,
        }
    }

    pub(super) async fn submit(
        connection: &Arc<Connection>,
        deadline: Instant,
        admit: impl FnOnce() -> Result<(), SandboxError>,
    ) -> Result<Job, SandboxError> {
        connection
            .execute(
                fixed_plan(ExecutionMode::ControlledShell),
                deadline,
                #[cfg(target_os = "linux")]
                None,
                |_| admit(),
            )
            .await
    }

    async fn full_generation(
        generation: u64,
    ) -> (Arc<Connection>, Vec<Job>, tokio::io::DuplexStream) {
        let (connection, frames) = test_connection(generation);
        let (writer, mut peer) = tokio::io::duplex(4096);
        tokio::spawn(frames.write_to(writer));
        let deadline = Instant::now() + Duration::from_secs(5);
        let requests = async {
            for expected in 1..=MAX_IN_FLIGHT_JOBS {
                let Some(SandboxRequest::Execute { id, .. }) = read_frame(&mut peer).await.unwrap()
                else {
                    panic!("expected execution request {expected}");
                };
                assert_eq!(id.generation, generation);
                assert_eq!(id.sequence, expected as u64);
            }
        };
        let batch = futures::future::join_all(
            (0..MAX_IN_FLIGHT_JOBS).map(|_| submit(&connection, deadline, || Ok(()))),
        );
        let (jobs, ()) = time::timeout_at(deadline, async { tokio::join!(batch, requests) })
            .await
            .unwrap();
        assert!(jobs.len() > QUEUE_FRAMES);
        assert_eq!(connection.jobs.lock().unwrap().len(), MAX_IN_FLIGHT_JOBS);
        assert_eq!(connection.capacity.available_permits(), 0);
        (
            connection,
            jobs.into_iter().map(Result::unwrap).collect(),
            peer,
        )
    }

    pub(super) async fn assert_pending<F: Future>(mut future: std::pin::Pin<&mut F>) {
        poll_fn(|cx| {
            assert!(future.as_mut().poll(cx).is_pending());
            Poll::Ready(())
        })
        .await;
    }

    #[tokio::test]
    async fn cancel_after_disconnect_preserves_only_received_terminal_evidence() {
        for stopped in [Some(false), Some(true), None] {
            let (mut job, _frames) = connected_test_job().await;
            let id = job.id;
            let connection = job.connection.clone();
            connection.jobs.lock().unwrap().get_mut(&id).unwrap().mode =
                ExecutionMode::ControlledShell;
            for stream in [OutputStream::Stdout, OutputStream::Stderr] {
                connection
                    .route(SandboxEvent::OutputEof { id, stream })
                    .unwrap();
            }
            if let Some(stopped) = stopped {
                connection
                    .route(SandboxEvent::Finished {
                        id,
                        completion: Completion {
                            spawned: true,
                            reaped: true,
                            stopped,
                            ..Completion::default()
                        },
                    })
                    .unwrap();
            }
            let control = super::super::ShellLifecycle::default();
            control.request_cancel();
            connection.retire();
            for expected in [OutputStream::Stdout, OutputStream::Stderr] {
                assert!(
                    matches!(job.next_execution(Some(&control)).await.unwrap().event,
                    SandboxEvent::OutputEof { stream, .. } if stream == expected)
                );
            }
            let last = job.next_execution(Some(&control)).await;
            match stopped {
                Some(expected) => assert!(matches!(last.unwrap().event,
                    SandboxEvent::Finished { completion, .. } if completion.reaped && completion.stopped == expected)),
                None => assert!(last.is_err()),
            }
        }
    }

    #[tokio::test]
    async fn dropping_cancelled_job_drains_without_a_second_cancel() {
        let (mut job, frames) = connected_test_job().await;
        let id = job.id;
        let connection = job.connection.clone();
        job.send_cancel().await.unwrap();
        job.send_cancel().await.unwrap();
        job.pending_ack = Some(SandboxRequest::InputClosed { id });
        drop(job);
        let (writer, mut peer) = tokio::io::duplex(1024);
        let task = tokio::spawn(frames.write_to(writer));
        let deadline = Instant::now() + Duration::from_secs(2);
        for cancel in [true, false] {
            let event: Option<SandboxRequest> = time::timeout_at(deadline, read_frame(&mut peer))
                .await
                .unwrap()
                .unwrap();
            match event.unwrap() {
                SandboxRequest::Cancel { id: got } if cancel => assert_eq!(got, id),
                SandboxRequest::InputClosed { id: got } if !cancel => assert_eq!(got, id),
                _ => panic!("expected exactly one cancel before the outstanding acknowledgement"),
            }
        }
        connection.retire();
        task.abort();
    }

    #[tokio::test]
    async fn cancelled_acknowledgement_is_flushed_by_job_cleanup() {
        use aleph_sandbox_provider_ipc::OutputStream;

        let (mut job, frames) = connected_test_job().await;
        let id = job.id;
        let connection = job.connection.clone();
        for _ in 0..QUEUE_FRAMES {
            connection
                .out
                .control
                .try_send(SandboxRequest::Cancel { id })
                .unwrap();
        }
        let mut ack = Box::pin(job.acknowledge(SandboxRequest::OutputCredit {
            id,
            stream: OutputStream::Stdout,
        }));
        assert_pending(ack.as_mut()).await;
        drop(ack);
        drop(job);

        let (writer, mut peer) = tokio::io::duplex(1024);
        let writer_task = tokio::spawn(frames.write_to(writer));
        let deadline = Instant::now() + Duration::from_secs(2);
        for _ in 0..=QUEUE_FRAMES {
            let event: Option<SandboxRequest> = time::timeout_at(deadline, read_frame(&mut peer))
                .await
                .unwrap()
                .unwrap();
            assert!(matches!(event, Some(SandboxRequest::Cancel { id: got }) if got == id));
        }
        let event: Option<SandboxRequest> = time::timeout_at(deadline, read_frame(&mut peer))
            .await
            .unwrap()
            .unwrap();
        assert!(
            matches!(event, Some(SandboxRequest::OutputCredit { id: got, stream: OutputStream::Stdout }) if got == id)
        );
        connection.retire();
        writer_task.abort();
    }

    #[tokio::test]
    async fn full_generation_waits_cancels_and_reuses_only_after_transport_terminal() {
        let (connection, mut jobs, mut peer) = full_generation(7).await;
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut queued = Box::pin(submit(&connection, deadline, || Ok(())));
        assert_pending(queued.as_mut()).await;
        let mut cancelled = Box::pin(submit(&connection, deadline, || {
            panic!("cancelled admission dispatched")
        }));
        assert_pending(cancelled.as_mut()).await;
        drop(cancelled);
        let elapsed = submit(
            &connection,
            Instant::now() + Duration::from_millis(20),
            || panic!("expired admission dispatched"),
        )
        .await
        .err()
        .unwrap();
        assert!(matches!(
            elapsed,
            SandboxError::Timeout {
                partial_stdout,
                partial_stderr,
                drain_incomplete: false,
                ..
            } if partial_stdout.is_empty() && partial_stderr.is_empty()
        ));
        assert!(connection.sequence.try_lock().is_ok());

        let abandoned = jobs.remove(0);
        let id = abandoned.id;
        drop(abandoned);
        let request: Option<SandboxRequest> = time::timeout_at(deadline, read_frame(&mut peer))
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(request, Some(SandboxRequest::Cancel { id: actual }) if actual == id));
        assert_eq!(connection.capacity.available_permits(), 0);
        assert_pending(queued.as_mut()).await;
        for stream in [OutputStream::Stdout, OutputStream::Stderr] {
            connection
                .route(SandboxEvent::OutputEof { id, stream })
                .unwrap();
            assert_pending(queued.as_mut()).await;
        }
        connection
            .route(SandboxEvent::Finished {
                id,
                completion: Completion {
                    spawned: true,
                    reaped: true,
                    ..Default::default()
                },
            })
            .unwrap();
        let replacement = time::timeout_at(deadline, queued).await.unwrap().unwrap();
        assert_eq!(replacement.id.sequence, MAX_IN_FLIGHT_JOBS as u64 + 1);
        let request = time::timeout_at(deadline, read_frame(&mut peer))
            .await
            .unwrap()
            .unwrap();
        assert!(
            matches!(request, Some(SandboxRequest::Execute { id, plan }) if id == replacement.id && plan.timeout < Duration::from_secs(5))
        );
        assert_eq!(connection.capacity.available_permits(), 0);
        connection.retire();
    }

    use crate::sandbox::context::{ShellSubmission, SHELL_SUBMISSION};
    use std::sync::atomic::{AtomicBool, Ordering};
    struct Source(AtomicBool);
    impl ShellSubmission for Source {
        fn submit(&self, send: Box<dyn FnOnce() + '_>) {
            if self.0.load(Ordering::SeqCst) {
                send();
            }
        }
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn shell_policy_windows_panel_commits_only_with_current_authority() {
        struct Panel(Source);
        impl ShellSubmission for Panel {
            fn is_panel_submission(&self) -> bool {
                true
            }
            fn submit(&self, send: Box<dyn FnOnce() + '_>) {
                self.0.submit(send);
            }
        }
        let (connection, frames) = test_connection(20);
        let (writer, mut peer) = tokio::io::duplex(4096);
        tokio::spawn(frames.write_to(writer));
        let deadline = Instant::now() + Duration::from_secs(5);
        for source in [
            Arc::new(Panel(Source(AtomicBool::new(false)))) as Arc<dyn ShellSubmission>,
            Arc::new(Source(AtomicBool::new(true))),
        ] {
            assert!(matches!(
                SHELL_SUBMISSION
                    .scope(Some(source), submit(&connection, deadline, || Ok(())))
                    .await,
                Err(SandboxError::CapabilityDenied { .. })
            ));
        }
        let source = Arc::new(Panel(Source(AtomicBool::new(true))));
        let job = SHELL_SUBMISSION
            .scope(Some(source), submit(&connection, deadline, || Ok(())))
            .await
            .unwrap();
        assert_eq!(job.id.sequence, 1);
        let frame = time::timeout_at(deadline, read_frame(&mut peer))
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(frame, Some(SandboxRequest::Execute { id, .. }) if id == job.id));
    }

    #[tokio::test]
    async fn shell_channel_retired_while_waiting_for_capacity_sends_nothing() {
        let source = Arc::new(Source(AtomicBool::new(true)));
        let (connection, jobs, mut peer) = full_generation(19).await;
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut waiting = Box::pin(SHELL_SUBMISSION.scope(
            Some(source.clone()),
            submit(&connection, deadline, || Ok(())),
        ));
        assert_pending(waiting.as_mut()).await;
        source.0.store(false, Ordering::SeqCst);
        let id = jobs[0].id;
        for stream in [OutputStream::Stdout, OutputStream::Stderr] {
            connection
                .route(SandboxEvent::OutputEof { id, stream })
                .unwrap();
        }
        connection
            .route(SandboxEvent::Finished {
                id,
                completion: Completion::default(),
            })
            .unwrap();
        assert!(matches!(
            time::timeout_at(deadline, waiting).await.unwrap(),
            Err(SandboxError::CapabilityDenied { .. })
        ));
        let next = submit(&connection, deadline, || Ok(())).await.unwrap();
        assert_eq!(next.id.sequence, MAX_IN_FLIGHT_JOBS as u64 + 1);
        let frame = time::timeout_at(deadline, read_frame(&mut peer))
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(frame, Some(SandboxRequest::Execute { id, .. }) if id == next.id));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn shell_channel_busy_pipe_preserves_the_generation() {
        let (mut connection, _frames) = test_connection(23);
        let mut child = Command::new("/bin/sleep")
            .arg("10")
            .stdin(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        tokio::io::AsyncWriteExt::write_all(&mut stdin, b"R")
            .await
            .unwrap();
        let writer = Wire {
            stdin,
            launched: 0,
            advanced: Default::default(),
        };
        assert_eq!(
            writer.check_packet(1).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        Arc::get_mut(&mut connection).unwrap().writer =
            Some(Arc::new(tokio::sync::Mutex::new(writer)));
        let source = Arc::new(Source(AtomicBool::new(true)));
        let deadline = Instant::now() + Duration::from_secs(5);
        assert!(SHELL_SUBMISSION
            .scope(Some(source), submit(&connection, deadline, || Ok(())))
            .await
            .is_err());
        assert!(!connection.closed.is_cancelled());
        assert_eq!(*connection.sequence.lock().await, 0);
        assert!(connection.jobs.lock().unwrap().is_empty());
        child.kill().await.unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn shell_channel_retired_while_waiting_for_writer_never_queues_an_execute() {
        let (mut connection, mut frames) = test_connection(23);
        use aleph_sandbox_provider_ipc::workspace_fd::{DescriptorSocket, RecordKind};
        let (core, provider) = DescriptorSocket::pair().unwrap();
        Arc::get_mut(&mut connection).unwrap().descriptors = core;
        let mut child = Command::new("/bin/cat")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut output = child.stdout.take().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        // Production has completed its handshake before the writer is shared.
        tokio::io::AsyncWriteExt::write_all(&mut stdin, b"R")
            .await
            .unwrap();
        assert_eq!(output.read_u8().await.unwrap(), b'R');
        let wire = Arc::new(tokio::sync::Mutex::new(Wire {
            stdin,
            launched: 0,
            advanced: Default::default(),
        }));
        Arc::get_mut(&mut connection).unwrap().writer = Some(wire.clone());
        let deadline = Instant::now() + Duration::from_secs(5);
        let locked = wire.lock().await;
        let source = Arc::new(Source(AtomicBool::new(true)));
        let mut waiting = Box::pin(SHELL_SUBMISSION.scope(
            Some(source.clone()),
            submit(&connection, deadline, || Ok(())),
        ));
        assert_pending(waiting.as_mut()).await;
        source.0.store(false, Ordering::SeqCst);
        drop(locked);
        assert!(matches!(
            waiting.await,
            Err(SandboxError::CapabilityDenied { .. })
        ));
        assert!(connection.jobs.lock().unwrap().is_empty());
        assert_eq!(*connection.sequence.lock().await, 0);
        // A queued launch can hold the preceding sequence even after releasing
        // the sequence lock. It must not be overtaken by a guarded submission.
        *connection.sequence.lock().await = 1;
        source.0.store(true, Ordering::SeqCst);
        let mut queued = Box::pin(SHELL_SUBMISSION.scope(
            Some(source.clone()),
            submit(&connection, deadline, || Ok(())),
        ));
        assert_pending(queued.as_mut()).await;
        source.0.store(false, Ordering::SeqCst);
        {
            let mut writer = wire.lock().await;
            writer.launched = 1;
            writer.advanced.notify_one();
        }
        assert!(matches!(
            time::timeout_at(deadline, queued).await.unwrap(),
            Err(SandboxError::CapabilityDenied { .. })
        ));
        assert_eq!(*connection.sequence.lock().await, 1);
        source.0.store(true, Ordering::SeqCst);
        // A valid but oversized plan must not put a prefix on the shared wire.
        let mut plan = fixed_plan(ExecutionMode::ControlledShell);
        plan.args = vec!["a".repeat(256 * 1024)];
        let oversized = connection.execute(
            plan,
            deadline,
            #[cfg(target_os = "linux")]
            None,
            |_| Ok(()),
        );
        assert!(SHELL_SUBMISSION
            .scope(Some(source.clone()), oversized)
            .await
            .is_err());
        assert!(!connection.closed.is_cancelled());
        assert_eq!(*connection.sequence.lock().await, 1);
        let job = SHELL_SUBMISSION
            .scope(
                Some(source.clone()),
                submit(&connection, deadline, || Ok(())),
            )
            .await
            .unwrap();
        assert_eq!(job.id.sequence, 2);
        assert_eq!(wire.lock().await.launched, 2);
        let frame = time::timeout_at(deadline, read_frame(&mut output))
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(frame, Some(SandboxRequest::ExecuteOnReady { id, .. }) if id == job.id));
        let fd = provider.receive(RecordKind::Spawn, job.id).unwrap();
        let mut peer = std::os::unix::net::UnixStream::from(std::os::fd::OwnedFd::from(fd));
        source.0.store(false, Ordering::SeqCst);
        let allowed = tokio::task::spawn_blocking(move || {
            aleph_sandbox_provider_ipc::workspace_fd::request_spawn(
                &mut peer,
                Duration::from_secs(1),
            )
        })
        .await
        .unwrap();
        assert!(!allowed);
        assert!(!connection.closed.is_cancelled());
        // A rejected job does not poison the generation. A later job with a
        // fresh source can launch, but losing its acknowledgement is terminal.
        for acknowledge in [true, false] {
            let active = Arc::new(Source(AtomicBool::new(true)));
            let next = SHELL_SUBMISSION
                .scope(Some(active), submit(&connection, deadline, || Ok(())))
                .await
                .unwrap();
            let frame = time::timeout_at(deadline, read_frame(&mut output))
                .await
                .unwrap()
                .unwrap();
            assert!(
                matches!(frame, Some(SandboxRequest::ExecuteOnReady { id, .. }) if id == next.id)
            );
            let fd = provider.receive(RecordKind::Spawn, next.id).unwrap();
            tokio::task::spawn_blocking(move || {
                use std::io::{Read, Write};
                let mut peer = std::os::unix::net::UnixStream::from(std::os::fd::OwnedFd::from(fd));
                assert!(aleph_sandbox_provider_ipc::workspace_fd::request_spawn(
                    &mut peer,
                    Duration::from_secs(1),
                ));
                if acknowledge {
                    peer.write_all(b"D").unwrap();
                    assert_eq!(peer.read(&mut [0]).unwrap(), 0);
                }
            })
            .await
            .unwrap();
            if !acknowledge {
                time::timeout_at(deadline, connection.closed.cancelled())
                    .await
                    .expect("missing creation receipt must retire the connection");
            }
            assert_eq!(connection.closed.is_cancelled(), !acknowledge);
            assert_pending(Box::pin(frames.receive()).as_mut()).await;
            // A creation receipt is not terminal. Dropping the live job sends
            // exactly one cancellation, while a retired connection sends none.
            let expected = next.id;
            drop(next);
            if acknowledge {
                assert!(matches!(
                    time::timeout_at(deadline, frames.receive()).await.unwrap(),
                    Some(SandboxRequest::Cancel { id }) if id == expected
                ));
            }
        }
        assert_pending(Box::pin(frames.receive()).as_mut()).await;
        child.kill().await.unwrap();
    }

    #[tokio::test]
    async fn full_generation_rechecks_admission_and_retires_on_incomplete_terminal() {
        let (connection, jobs, mut peer) = full_generation(11).await;
        let deadline = Instant::now() + Duration::from_secs(5);
        let validated = std::cell::Cell::new(false);
        let mut stale = Box::pin(submit(&connection, deadline, || {
            validated.set(true);
            Err(SandboxError::CapabilityDenied {
                reason: "admission revalidation denied execution".into(),
            })
        }));
        assert_pending(stale.as_mut()).await;
        assert!(!validated.get());
        let id = jobs[0].id;
        for stream in [OutputStream::Stdout, OutputStream::Stderr] {
            connection
                .route(SandboxEvent::OutputEof { id, stream })
                .unwrap();
        }
        connection
            .route(SandboxEvent::Finished {
                id,
                completion: Completion::default(),
            })
            .unwrap();
        let error = time::timeout_at(deadline, stale)
            .await
            .unwrap()
            .err()
            .unwrap();
        assert!(validated.get());
        assert!(matches!(
            error,
            SandboxError::CapabilityDenied { reason }
                if reason == "admission revalidation denied execution"
        ));
        let replacement = submit(&connection, deadline, || Ok(())).await.unwrap();
        assert_eq!(replacement.id.sequence, MAX_IN_FLIGHT_JOBS as u64 + 1);
        let request = time::timeout_at(deadline, read_frame(&mut peer))
            .await
            .unwrap()
            .unwrap();
        assert!(
            matches!(request, Some(SandboxRequest::Execute { id, .. }) if id == replacement.id)
        );

        let mut old = Box::pin(submit(&connection, deadline, || {
            panic!("retired generation dispatched")
        }));
        assert_pending(old.as_mut()).await;
        let error = connection
            .route(SandboxEvent::Finished {
                id: replacement.id,
                completion: Completion::default(),
            })
            .unwrap_err();
        assert!(error
            .to_string()
            .contains("terminal evidence is incomplete"));
        assert_eq!(connection.capacity.available_permits(), 0);
        connection.retire();
        assert_eq!(connection.capacity.available_permits(), MAX_IN_FLIGHT_JOBS);
        assert!(connection.jobs.lock().unwrap().is_empty());
        let error = time::timeout_at(deadline, old)
            .await
            .unwrap()
            .err()
            .unwrap();
        assert_eq!(error.to_string(), execution_error(closed()).to_string());
    }
}
