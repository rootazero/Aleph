//! Fixed Git jobs use the existing provider connection and terminal accounting.
use super::super::SandboxProvider;
use super::*;
use crate::builtin_tools::bash_interaction::git_reply;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use crate::sandbox::atomic_pipe::{AtomicPipe, Delivery};

pub(crate) enum GitSubmission {
    Committed,
    Unknown,
}
use crate::sandbox::{
    shell_lifecycle::ShellEffectDenied as Denied, ExecutionPolicy, ShellWorkspace,
};
use aleph_sandbox_provider_ipc::{
    git_workspace::WorkspaceIdentity, packet, TerminalFrame, TerminalLaunch,
};
#[cfg(any(test, not(unix)))]
use std::pin::Pin;
#[cfg(any(test, not(unix)))]
use std::task::{Context, Poll, Waker};
#[cfg(any(test, not(unix)))]
use tokio::io::AsyncWrite;

pub struct GitLaunch {
    provider: Arc<SandboxProvider>,
    connection: Arc<Connection>,
    policy: ExecutionPolicy,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pipe: (std::fs::File, AtomicPipe),
    deadline: Instant,
}

pub(crate) struct GitJob {
    provider: Arc<SandboxProvider>,
    job: Job,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    input: AtomicPipe,
}

#[cfg(any(test, not(unix)))]
fn submit(wire: &mut (impl AsyncWrite + Unpin), bytes: &[u8]) -> Result<(), Denied> {
    let mut cx = Context::from_waker(Waker::noop());
    match Pin::new(wire).poll_write(&mut cx, bytes) {
        Poll::Ready(Ok(n)) if n == bytes.len() => Ok(()),
        Poll::Pending => Err(Denied::Backpressure),
        _ => Err(Denied::ReaderGone),
    }
}

impl Connection {
    fn live_git_jobs(
        &self,
    ) -> Result<std::sync::MutexGuard<'_, HashMap<ExecutionId, JobRoute>>, Denied> {
        let jobs = self.jobs.try_lock().map_err(|_| Denied::Busy)?;
        if self.closed.is_cancelled() {
            return Err(Denied::Stale);
        }
        Ok(jobs)
    }

    fn git_job_guard(
        &self,
        id: ExecutionId,
    ) -> Result<std::sync::MutexGuard<'_, HashMap<ExecutionId, JobRoute>>, Denied> {
        let jobs = self.live_git_jobs()?;
        if !jobs.contains_key(&id) {
            return Err(Denied::ReaderGone);
        }
        Ok(jobs)
    }

    pub(super) fn submit_packet(&self, wire: &mut Wire, bytes: &[u8]) -> Result<(), Denied> {
        if self.closed.is_cancelled() {
            return Err(Denied::Stale);
        }
        #[cfg(not(unix))]
        let result = submit(&mut wire.stdin, bytes);
        // Descriptors have already been handed off. Tokio may still report
        // Pending for an empty pipe until the reactor observes writability.
        #[cfg(unix)]
        let result = {
            use std::os::fd::AsRawFd;
            // SAFETY: the exclusive Wire owns a nonblocking pipe, and bytes
            // remains valid for this single synchronous system call.
            let written =
                unsafe { libc::write(wire.stdin.as_raw_fd(), bytes.as_ptr().cast(), bytes.len()) };
            if written == bytes.len() as isize {
                Ok(())
            } else if written < 0 && io::Error::last_os_error().kind() == io::ErrorKind::WouldBlock
            {
                Err(Denied::Backpressure)
            } else {
                Err(Denied::ReaderGone)
            }
        };
        if result == Err(Denied::ReaderGone) {
            // The next packet must never follow an uncertain or partial frame.
            self.closed.cancel();
        }
        result
    }
}

impl GitLaunch {
    pub(in crate::sandbox::provider) fn prepare(
        provider: Arc<SandboxProvider>,
        policy: ExecutionPolicy,
        timeout: Duration,
    ) -> Result<Self, SandboxError> {
        let connection = provider.connection()?;
        if policy.provider_generation != Some(connection.generation)
            || !aleph_sandbox_provider_ipc::execution_modes()
                .contains(&ExecutionMode::GitObjectType)
        {
            return Err(execution_error("fixed Git provider unavailable"));
        }
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        let pipe = aleph_sandbox_provider_ipc::workspace_fd::git_pipe()
            .and_then(|(reader, writer)| AtomicPipe::new(writer).map(|input| (reader, input)))
            .map_err(|_| execution_error("Git input unavailable"))?;
        Ok(Self {
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            pipe,
            provider,
            connection,
            policy,
            deadline: Instant::now()
                .checked_add(timeout)
                .ok_or_else(|| execution_error("Git timeout out of range"))?,
        })
    }

    /// An operator may leave a rule confirmation open across provider retirement.
    pub(crate) fn check_admission(&self) -> Result<(), SandboxError> {
        self.approval_guard().map(drop)
    }

    pub(crate) fn approval_guard(&self) -> Result<impl Sized + '_, SandboxError> {
        if let Some(paths) = &self.policy.dispatch_paths {
            paths.revalidate()?;
        }
        // Same lock order as start and send. Do not wait on a transport callback.
        let jobs = self
            .connection
            .live_git_jobs()
            .map_err(|_| execution_error("Git provider unavailable"))?;
        let owner = self
            .provider
            .owner
            .state
            .try_lock()
            .map_err(|_| execution_error("Git provider busy"))?;
        let current = self.provider.admitted_connection(&owner)?;
        if !Arc::ptr_eq(&current, &self.connection) {
            return Err(execution_error("fixed Git provider retired"));
        }
        if Instant::now() >= self.deadline {
            return Err(execution_error("fixed Git approval expired"));
        }
        Ok((owner, jobs))
    }

    pub(crate) fn terminal_adapters(&self) -> &[TerminalAdapter] {
        &self.connection.terminal_adapters
    }

    pub(crate) fn start_terminal(
        mut self,
        workspace: &ShellWorkspace,
        repository: WorkspaceIdentity,
        hex_len: u8,
    ) -> Result<TerminalJob, Denied> {
        if !self
            .terminal_adapters()
            .contains(&TerminalAdapter::GitObjectType)
            || !matches!(hex_len, 40 | 64)
        {
            return Err(Denied::NotWritable);
        }
        let job = self.start_job(workspace, repository, hex_len, true)?;
        Ok(TerminalJob {
            provider: self.provider,
            job,
            hex_len,
            binding: None,
            prefix: 0,
            reply: None,
            retired: false,
        })
    }

    pub(crate) fn start(
        mut self,
        workspace: &ShellWorkspace,
        repository: WorkspaceIdentity,
        hex_len: u8,
    ) -> Result<GitJob, Denied> {
        let job = self.start_job(workspace, repository, hex_len, false)?;
        Ok(GitJob {
            provider: self.provider,
            job,
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            input: self.pipe.1,
        })
    }

    fn start_job(
        &mut self,
        workspace: &ShellWorkspace,
        repository: WorkspaceIdentity,
        hex_len: u8,
        terminal: bool,
    ) -> Result<Job, Denied> {
        let c = &self.connection;
        let identity =
            WorkspaceIdentity::from_file(workspace.directory()).map_err(|_| Denied::Stale)?;
        identity
            .verify(workspace.directory(), workspace.path())
            .map_err(|_| Denied::Stale)?;
        if let Some(paths) = self.policy.dispatch_paths.as_ref() {
            paths.revalidate().map_err(|_| Denied::Stale)?;
        }
        let capacity = c
            .capacity
            .clone()
            .try_acquire_owned()
            .map_err(|_| Denied::Busy)?;
        let mut sequence = c.sequence.try_lock().map_err(|_| Denied::Busy)?;
        let mut wire = c
            .writer
            .as_ref()
            .ok_or(Denied::NotWritable)?
            .try_lock()
            .map_err(|_| Denied::Busy)?;
        if wire.launched != *sequence {
            return Err(Denied::Busy);
        }
        let mut jobs = c.live_git_jobs()?;
        let owner = self
            .provider
            .owner
            .state
            .try_lock()
            .map_err(|_| Denied::Busy)?;
        self.provider.admitted(&owner).map_err(|_| Denied::Stale)?;
        self.provider
            .handle()
            .acquire_call(c.generation)
            .map_err(|_| Denied::Stale)?;
        let id = ExecutionId {
            generation: c.generation,
            sequence: sequence.checked_add(1).ok_or(Denied::Expired)?,
        };
        let timeout = self.deadline.saturating_duration_since(Instant::now());
        if timeout.is_zero() {
            return Err(Denied::Expired);
        }
        let expires_at = std::time::SystemTime::now()
            .checked_add(timeout)
            .ok_or(Denied::Expired)?;
        let request = if terminal {
            SandboxRequest::ExecuteTerminal {
                id,
                root: workspace.path().to_owned(),
                identity,
                launch: TerminalLaunch::GitObjectType {
                    repository,
                    object_id_hex_len: hex_len,
                },
                timeout,
                expires_at,
                max_output_bytes: 65536,
            }
        } else {
            SandboxRequest::ExecuteGitObjectType {
                id,
                root: workspace.path().to_owned(),
                identity,
                repository,
                object_id_hex_len: hex_len,
                timeout,
                expires_at,
                max_output_bytes: 65536,
            }
        };
        let bytes = packet(&request).map_err(|_| Denied::TooLarge)?;
        #[cfg(unix)]
        wire.check_packet(bytes.len()).map_err(|e| match e.kind() {
            io::ErrorKind::WouldBlock => Denied::Backpressure,
            io::ErrorKind::InvalidInput => Denied::TooLarge,
            _ => Denied::ReaderGone,
        })?;
        // A launcher PID does not prove the sandbox initialized or Git started.
        // Commit the reserved null OID under the same guards as launch, before
        // the provider receives either descriptor. Never expose this exchange.
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if !terminal {
            let input = &mut self.pipe.1;
            let mut probe = [b'0'; 65];
            let last = usize::from(hex_len);
            if !matches!(last, 40 | 64) {
                return Err(Denied::NotWritable);
            }
            probe[last] = b'\n';
            if !matches!(input.apply(Some(&probe[..=last]))?,Delivery::Written(n) if n == last+1) {
                return Err(Denied::ReaderGone);
            }
        }
        let (events, rx) = mpsc::channel(8);
        #[cfg(target_os = "linux")]
        c.descriptors
            .send(
                aleph_sandbox_provider_ipc::workspace_fd::RecordKind::Workspace,
                id,
                workspace.directory(),
            )
            .map_err(|_| Denied::ReaderGone)?;
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if !terminal {
            c.descriptors
                .send(
                    aleph_sandbox_provider_ipc::workspace_fd::RecordKind::GitReader,
                    id,
                    &self.pipe.0,
                )
                .map_err(|_| {
                    c.closed.cancel();
                    Denied::ReaderGone
                })?;
        }
        if let Err(reason) = c.submit_packet(&mut wire, &bytes) {
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            c.closed.cancel(); // The descriptor stream already advanced.
            return Err(reason);
        }
        *sequence = id.sequence;
        wire.launched = id.sequence;
        jobs.insert(
            id,
            JobRoute {
                events,
                mode: ExecutionMode::GitObjectType,
                eof: [false; 2],
                managed_reaped: false,
                terminal: terminal.then(TerminalRoute::default),
                _capacity: capacity,
            },
        );
        Ok(Job {
            id,
            events: rx,
            connection: c.clone(),
            _spawn: None,
            pending_ack: None,
            cancel_sent: false,
            finished: false,
        })
    }
}

impl GitJob {
    fn guard<'a>(job: &'a Job, provider: &'a SandboxProvider) -> Result<impl Sized + 'a, Denied> {
        let jobs = job.connection.git_job_guard(job.id)?;
        let owner = provider.owner.state.try_lock().map_err(|_| Denied::Busy)?;
        let current = provider
            .admitted_connection(&owner)
            .map_err(|_| Denied::Stale)?;
        if !Arc::ptr_eq(&current, &job.connection) || current.generation != job.id.generation {
            return Err(Denied::Stale);
        }
        Ok((owner, jobs))
    }

    pub(crate) fn approval_guard(&self) -> Result<impl Sized + '_, Denied> {
        Self::guard(&self.job, &self.provider)
    }

    pub(crate) fn send(&mut self, bytes: Option<Vec<u8>>) -> Result<GitSubmission, Denied> {
        let _guard = Self::guard(&self.job, &self.provider)?;
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        match self.input.apply(bytes.as_deref())? {
            Delivery::Written(_) | Delivery::Closed => Ok(GitSubmission::Committed),
            Delivery::AlreadyClosed => Err(Denied::NotWritable),
            Delivery::Ambiguous => Ok(GitSubmission::Unknown),
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            let _ = bytes;
            Err(Denied::NotWritable)
        }
    }

    pub(crate) fn retirement(&self) -> CancellationToken {
        self.job.connection.closed.clone()
    }

    pub(crate) async fn stop(&mut self) -> bool {
        self.job.stop_dialogue().await
    }

    pub(crate) async fn ready(&mut self) -> Result<(), Denied> {
        let frame = self.job.next().await.map_err(|_| Denied::ReaderGone)?;
        match frame.event {
            SandboxEvent::Ready {
                service_pid: None, ..
            } => match self.reply(false).await? {
                Some("missing") => Ok(()),
                _ => Err(Denied::NotWritable),
            },
            SandboxEvent::Finished { completion, .. } => {
                if !completion.spawned || completion.reaped {
                    self.job.finish();
                }
                Err(Denied::ReaderGone)
            }
            _ => Err(Denied::NotWritable),
        }
    }

    pub(crate) async fn reply(&mut self, close: bool) -> Result<Option<&'static str>, Denied> {
        loop {
            match self.job.next().await.map_err(|_| Denied::ReaderGone)?.event {
                SandboxEvent::Output {
                    id,
                    stream: OutputStream::Stdout,
                    chunk,
                } if !close => {
                    let result = git_reply(&chunk.into_bytes()).map_err(|_| Denied::Stale)?;
                    self.job
                        .acknowledge(SandboxRequest::OutputCredit {
                            id,
                            stream: OutputStream::Stdout,
                        })
                        .await
                        .map_err(|_| Denied::ReaderGone)?;
                    return Ok(Some(result));
                }
                SandboxEvent::OutputEof { .. } if close => (),
                SandboxEvent::Finished { completion, .. } => {
                    if !completion.spawned || completion.reaped {
                        self.job.finish();
                    }
                    return if close
                        && completion.spawned
                        && completion.reaped
                        && !completion.stopped
                        && completion.error.is_none()
                        && !completion.drain_incomplete
                        && completion.exit_code == Some(0)
                    {
                        Ok(None)
                    } else {
                        Err(Denied::ReaderGone)
                    };
                }
                _ => return Err(Denied::Stale),
            }
        }
    }
}

impl Job {
    // An interrupt consumes a writable prompt, so all authorized replies have
    // already been published. JobRoute validates both EOFs before Finished.
    async fn drain_interrupted_terminal(&mut self) -> bool {
        while let Ok(frame) = self.next().await {
            match frame.event {
                SandboxEvent::OutputEof { .. } => continue,
                SandboxEvent::Finished { completion, .. } => {
                    self.finish();
                    return completion.spawned
                        && completion.reaped
                        && completion.error.is_none()
                        && !completion.drain_incomplete;
                }
                _ => break,
            }
        }
        false
    }

    async fn stop_dialogue(&mut self) -> bool {
        if self.finished {
            return true;
        }
        let id = self.id;
        let closed = self.connection.closed.clone();
        let drain = async {
            self.send_cancel().await.ok()?;
            loop {
                match self.next().await.ok()?.event {
                    SandboxEvent::Output { stream, .. } => self
                        .acknowledge(SandboxRequest::OutputCredit { id, stream })
                        .await
                        .ok()?,
                    SandboxEvent::Finished { completion, .. } => {
                        self.finish();
                        return Some(!completion.spawned || completion.reaped);
                    }
                    _ => (),
                }
            }
        };
        // This runs in the job supervisor, outside the caller's shutdown
        // budget. Keep receiving evidence until the connection retires.
        if matches!(
            tokio::select! { biased; _ = closed.cancelled() => None, done = drain => done },
            Some(true)
        ) {
            return true;
        }
        // A terminal receipt may already be queued when the control writer
        // disappears. Only a validated terminal or matching Stopped counts.
        while let Some(frame) = self.events.recv().await {
            if matches!(frame.event, SandboxEvent::Finished { .. }) {
                self.finish();
                return true;
            }
        }
        if self.connection.cleanup_confirmed.is_cancelled() {
            self.finish();
            return true;
        }
        false
    }
}

/// A private fixed Git terminal. The caller owns application authorization
/// and consumes the corresponding prompt inside the live effect guard.
pub(crate) struct TerminalJob {
    provider: Arc<SandboxProvider>,
    job: Job,
    hex_len: u8,
    binding: Option<TerminalBinding>,
    prefix: usize,
    reply: Option<&'static str>,
    retired: bool,
}

impl TerminalJob {
    pub(crate) async fn drain_interrupt(&mut self) -> bool {
        self.retired && self.job.drain_interrupted_terminal().await
    }

    pub(crate) fn retirement(&self) -> CancellationToken {
        self.job.connection.closed.clone()
    }

    pub(crate) async fn stop(&mut self) -> bool {
        self.retired = true;
        self.binding = None;
        self.job.stop_dialogue().await
    }

    pub(crate) fn binding(&self) -> Option<TerminalBinding> {
        self.binding
    }

    fn guard<'a>(
        job: &'a Job,
        provider: &'a SandboxProvider,
        binding: TerminalBinding,
        hex_len: u8,
    ) -> Result<impl Sized + 'a, Denied> {
        let jobs = job.connection.git_job_guard(job.id)?;
        if jobs[&job.id]
            .terminal
            .as_ref()
            .and_then(|route| route.current)
            != Some((
                binding,
                TerminalState::GitObjectType {
                    object_id_hex_len: hex_len,
                },
            ))
        {
            return Err(Denied::NotWritable);
        }
        let owner = provider.owner.state.try_lock().map_err(|_| Denied::Busy)?;
        let current = provider
            .admitted_connection(&owner)
            .map_err(|_| Denied::Stale)?;
        if !Arc::ptr_eq(&current, &job.connection) || current.generation != job.id.generation {
            return Err(Denied::Stale);
        }
        Ok((owner, jobs))
    }

    pub(crate) fn approval_guard(&self) -> Result<impl Sized + '_, Denied> {
        Self::guard(
            &self.job,
            &self.provider,
            self.binding.ok_or(Denied::NotWritable)?,
            self.hex_len,
        )
    }

    fn checked_frame(&self, frame: &TerminalFrame) -> Result<(TerminalBinding, usize), Denied> {
        let binding = self.binding.ok_or(Denied::NotWritable)?;
        let prefix = frame
            .git_prefix(self.prefix, usize::from(self.hex_len))
            .ok_or(Denied::NotWritable)?;
        Ok((binding, prefix))
    }

    pub(crate) fn validate_frame(&self, frame: &TerminalFrame) -> Result<(), Denied> {
        self.checked_frame(frame).map(drop)
    }

    pub(crate) fn submit(&mut self, frame: TerminalFrame) -> Result<(), Denied> {
        let (binding, prefix) = self.checked_frame(&frame)?;
        self.send(
            binding,
            SandboxRequest::TerminalWrite {
                id: self.job.id,
                binding,
                frame,
            },
        )?;
        self.prefix = prefix;
        Ok(())
    }

    pub(crate) fn interrupt(&mut self) -> Result<(), Denied> {
        let binding = self.binding.ok_or(Denied::NotWritable)?;
        self.send(
            binding,
            SandboxRequest::TerminalInterrupt {
                id: self.job.id,
                binding,
            },
        )?;
        self.retired = true;
        Ok(())
    }

    fn send(&mut self, binding: TerminalBinding, request: SandboxRequest) -> Result<(), Denied> {
        let c = &self.job.connection;
        let bytes = packet(&request).map_err(|_| Denied::TooLarge)?;
        let mut wire = c
            .writer
            .as_ref()
            .ok_or(Denied::NotWritable)?
            .try_lock()
            .map_err(|_| Denied::Busy)?;
        let _guard = Self::guard(&self.job, &self.provider, binding, self.hex_len)?;
        self.binding = None;
        if let Err(error) = c.submit_packet(&mut wire, &bytes) {
            self.retired = true;
            return Err(error);
        }
        Ok(())
    }

    pub(crate) async fn next_state(
        &mut self,
    ) -> Result<(TerminalBinding, TerminalState, Option<&'static str>), Denied> {
        if self.retired {
            return Err(Denied::NotWritable);
        }
        loop {
            match self.job.next().await.map_err(|_| Denied::ReaderGone)?.event {
                SandboxEvent::Ready {
                    service_pid: None, ..
                } => {}
                SandboxEvent::Output {
                    id,
                    stream: OutputStream::Stdout,
                    chunk,
                } if self.reply.is_none() => {
                    self.reply = Some(git_reply(&chunk.into_bytes()).map_err(|_| Denied::Stale)?);
                    self.job
                        .acknowledge(SandboxRequest::OutputCredit {
                            id,
                            stream: OutputStream::Stdout,
                        })
                        .await
                        .map_err(|_| Denied::ReaderGone)?;
                }
                SandboxEvent::TerminalState { binding, state, .. } => {
                    self.binding = None;
                    if let TerminalState::GitObjectType { object_id_hex_len } = state {
                        if object_id_hex_len != self.hex_len {
                            return Err(Denied::NotWritable);
                        }
                        self.binding = Some(binding);
                    }
                    return Ok((binding, state, self.reply.take()));
                }
                SandboxEvent::Finished { .. } => {
                    self.job.finish();
                    self.binding = None;
                    self.retired = true;
                    return Err(Denied::ReaderGone);
                }
                _ => return Err(Denied::NotWritable),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn shell_policy_terminal_interrupt_requires_both_streams_and_complete_drain() {
        use aleph_sandbox_provider_ipc::Completion;
        for (stderr_eof, incomplete) in [(false, false), (true, true), (true, false)] {
            let (mut job, _requests) = connected_test_job().await;
            let id = job.id;
            let connection = job.connection.clone();
            connection.jobs.lock().unwrap().get_mut(&id).unwrap().mode =
                ExecutionMode::GitObjectType;
            for stream in [OutputStream::Stdout, OutputStream::Stderr] {
                if stream == OutputStream::Stdout || stderr_eof {
                    connection
                        .receive_test_event(SandboxEvent::OutputEof { id, stream })
                        .unwrap();
                }
            }
            let receipt = connection.receive_test_event(SandboxEvent::Finished {
                id,
                completion: Completion {
                    spawned: true,
                    reaped: true,
                    drain_incomplete: incomplete,
                    ..Default::default()
                },
            });
            assert_eq!(receipt.is_ok(), stderr_eof);
            assert_eq!(
                job.drain_interrupted_terminal().await,
                stderr_eof && !incomplete
            );
            assert_eq!(job.finished, stderr_eof);
        }
    }

    #[tokio::test]
    async fn shell_policy_terminal_validate_frame_before_approval() {
        let (job, _requests) = connected_test_job().await;
        let mut terminal = TerminalJob {
            job,
            provider: SandboxProvider::new(crate::sandbox::SandboxConfig::default()),
            hex_len: 40,
            binding: Some(TerminalBinding {
                consumer: 1,
                generation: 1,
                sequence: 2,
            }),
            prefix: 3,
            reply: None,
            retired: false,
        };
        for invalid in [
            "HEAD\n".to_owned(),
            "a".repeat(38),
            format!("{}\n", "a".repeat(36)),
        ] {
            let frame = TerminalFrame::parse(&invalid).unwrap();
            assert_eq!(terminal.validate_frame(&frame), Err(Denied::NotWritable));
            assert_eq!(terminal.submit(frame), Err(Denied::NotWritable));
        }
        let valid = TerminalFrame::parse(&format!("{}\n", "a".repeat(37))).unwrap();
        assert_eq!(terminal.validate_frame(&valid), Ok(()));
        assert_eq!(terminal.prefix, 3);
        terminal.binding = None;
        assert_eq!(terminal.validate_frame(&valid), Err(Denied::NotWritable));
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn bash_interaction_late_scope_receipt_still_settles() {
        use aleph_sandbox_provider_ipc::workspace_fd::git_pipe;
        let (job, _requests) = connected_test_job().await;
        let connection = job.connection.clone();
        let (_reader, writer) = git_pipe().unwrap();
        let mut git = GitJob {
            job,
            input: AtomicPipe::new(writer).unwrap(),
            provider: SandboxProvider::new(crate::sandbox::SandboxConfig::default()),
        };
        let stop = git.stop();
        tokio::pin!(stop);
        assert!(
            time::timeout(STOP_WAIT + Duration::from_millis(50), &mut stop)
                .await
                .is_err()
        );
        connection.cleanup_confirmed.cancel();
        connection.retire();
        assert!(stop.await);
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn bash_interaction_retirement_requires_terminal_or_scope_evidence() {
        use aleph_sandbox_provider_ipc::{workspace_fd::git_pipe, Completion};
        for (stopped, terminal) in [(false, false), (false, true), (true, false)] {
            let (job, requests) = connected_test_job().await;
            let connection = job.connection.clone();
            if terminal {
                connection
                    .receive_test_event(SandboxEvent::Finished {
                        id: job.id,
                        completion: Completion::default(),
                    })
                    .unwrap();
            }
            if stopped {
                connection.cleanup_confirmed.cancel();
            }
            connection.retire();
            drop(requests);
            let (_reader, writer) = git_pipe().unwrap();
            let mut git = GitJob {
                job,
                input: AtomicPipe::new(writer).unwrap(),
                provider: SandboxProvider::new(crate::sandbox::SandboxConfig::default()),
            };
            assert!(git.retirement().is_cancelled());
            assert_eq!(git.stop().await, stopped || terminal);
        }
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn bash_interaction_launcher_ready_is_not_a_git_reply() {
        use aleph_sandbox_provider_ipc::{workspace_fd::git_pipe, StreamChunk};
        for expected in [None, Some("tree\n"), Some("missing\n")] {
            let (job, _requests) = connected_test_job().await;
            let id = job.id;
            let connection = job.connection.clone();
            connection
                .receive_test_event(SandboxEvent::Ready {
                    id,
                    service_pid: None,
                })
                .unwrap();
            let (_reader, writer) = git_pipe().unwrap();
            let mut git = GitJob {
                job,
                input: AtomicPipe::new(writer).unwrap(),
                provider: SandboxProvider::new(crate::sandbox::SandboxConfig::default()),
            };
            let ready = git.ready();
            tokio::pin!(ready);
            assert!(futures::poll!(&mut ready).is_pending());
            let event = match expected {
                None => SandboxEvent::OutputEof {
                    id,
                    stream: OutputStream::Stdout,
                },
                Some(data) => SandboxEvent::Output {
                    id,
                    stream: OutputStream::Stdout,
                    chunk: StreamChunk::new(data.as_bytes().to_vec()).unwrap(),
                },
            };
            connection.receive_test_event(event).unwrap();
            assert_eq!(ready.await.is_ok(), expected == Some("missing\n"));
        }
    }

    #[tokio::test]
    async fn bash_interaction_finished_job_cannot_prompt_on_live_connection() {
        let (mut job, _requests) = connected_test_job().await;
        let c = job.connection.clone();
        let id = job.id;
        assert!(c.git_job_guard(id).is_ok());
        c.jobs.lock().unwrap().remove(&id).unwrap();
        job.finish();
        assert!(c.live_git_jobs().is_ok());
        assert!(matches!(c.git_job_guard(id), Err(Denied::ReaderGone)));
    }

    #[test]
    fn bash_interaction_capacity_does_not_survive_retirement() {
        let (c, _frames) = test_connection(1);
        let _permit = c.capacity.clone().try_acquire_owned().unwrap();
        assert!(c.live_git_jobs().is_ok());
        c.retire();
        assert!(matches!(c.live_git_jobs(), Err(Denied::Stale)));
    }

    #[tokio::test]
    async fn bash_interaction_never_queues_or_retries_a_partial_packet() {
        use tokio::io::AsyncReadExt;
        let (mut writer, mut reader) = tokio::io::duplex(4);
        assert_eq!(submit(&mut writer, b"12345"), Err(Denied::ReaderGone));
        assert_eq!(submit(&mut writer, b"test"), Err(Denied::Backpressure));
        drop(writer);
        let mut data = Vec::new();
        reader.read_to_end(&mut data).await.unwrap();
        assert_eq!(data, b"1234");
    }
}
