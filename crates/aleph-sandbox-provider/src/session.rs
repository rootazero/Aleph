use std::{collections::HashMap, fs::File, io, path::PathBuf, sync::Arc, time::Duration};

use aleph_sandbox_provider_ipc::{
    queue::{outbound, Outbound},
    read_frame, write_frame, Completion, ExecutionFailure, ExecutionId, ExecutionMode,
    ExecutionPlan, ModePreflight, NativePreflight, ObservationVersion, OutputStream, SandboxEvent,
    SandboxRequest, Sequence, StdinMode, StreamChunk, MAX_STREAM_BYTES, OBSERVATIONS_ENV,
    PROTOCOL_VERSION, PROVIDER_ID,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    sync::{mpsc, Semaphore},
    task::JoinSet,
    time::Instant,
};
use tokio_util::sync::CancellationToken;

#[cfg(any(target_os = "linux", target_os = "macos", all(windows, test)))]
mod git;
#[cfg(any(target_os = "linux", target_os = "macos", test))]
mod terminal;

use crate::sandbox::{
    driver::OsSandboxDriverTrait,
    live_tail::{LiveTail, LIVE_TAIL},
    platforms::create_platform_driver,
    shell_lifecycle::{Reports, ShellLifecycle},
    SandboxError, SandboxOutput,
};

const CLEANUP_LIMIT: Duration = Duration::from_secs(3);

pub async fn serve<R, W>(
    generation: u64,
    mut reader: R,
    mut writer: W,
    startup: impl Fn(&str),
    #[cfg(any(target_os = "linux", target_os = "macos"))] descriptors: Arc<
        aleph_sandbox_provider_ipc::workspace_fd::DescriptorSocket,
    >,
) -> io::Result<()>
where
    R: AsyncRead + Send + Unpin + 'static,
    W: AsyncWrite + Send + Unpin + 'static,
{
    let modes = aleph_sandbox_provider_ipc::execution_modes();
    let observations = (std::env::var(OBSERVATIONS_ENV).as_deref()
        == Ok(ObservationVersion::V1_ENV_VALUE))
    .then_some(ObservationVersion::V1);
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let offer_terminal =
        cfg!(debug_assertions) && observations.is_some() && terminal::open().is_ok();
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let offer_terminal = false;
    startup("writing Hello");
    write_frame(
        &mut writer,
        &SandboxEvent::Hello {
            provider: PROVIDER_ID.into(),
            protocol: PROTOCOL_VERSION,
            generation,
            modes: modes.to_vec(),
            terminal_adapters: offer_terminal
                .then_some(aleph_sandbox_provider_ipc::capabilities::TerminalAdapter::GitObjectType)
                .into_iter()
                .collect(),
            observations,
        },
    )
    .await?;
    startup("Hello flushed");
    let Some(SandboxRequest::Configure {
        generation: configured,
        mut config,
    }) = read_frame(&mut reader).await?
    else {
        return Err(invalid("provider requires configuration before execution"));
    };
    if configured != generation {
        return Err(invalid("configuration generation mismatch"));
    }
    if cfg!(target_os = "windows") && !config.protected_read_paths.is_empty() {
        config.windows.require_app_container = true;
    }
    let driver = create_platform_driver(&config);
    let config = Arc::new(config);
    let native = observations.map(|_| NativePreflight {
        platform: driver.platform().into(),
        modes: modes
            .iter()
            .map(|&mode| ModePreflight {
                mode,
                outcome: driver.mode_preflight(mode),
            })
            .collect(),
    });
    write_frame(
        &mut writer,
        &SandboxEvent::Configured { generation, native },
    )
    .await?;

    let disconnected = CancellationToken::new();
    let (out, frames) = outbound();
    let writer_task = tokio::spawn({
        let disconnected = disconnected.clone();
        async move {
            let result = frames.write_to(writer).await;
            disconnected.cancel();
            result
        }
    });
    let (incoming, mut requests) = mpsc::channel(1);
    let reader_task = tokio::spawn(async move {
        loop {
            let frame = read_frame::<_, SandboxRequest>(&mut reader).await;
            let closed = !matches!(&frame, Ok(Some(_)));
            if incoming.send(frame).await.is_err() || closed {
                break;
            }
        }
    });
    #[cfg(target_os = "linux")]
    let reports_descriptors = Arc::new(tokio::sync::Mutex::new(descriptors.clone()));
    let mut sequence = Sequence::new(generation);
    let mut jobs: HashMap<ExecutionId, Job> = HashMap::new();
    let mut running: JoinSet<(ExecutionId, io::Result<Option<PendingTerminal>>)> = JoinSet::new();
    let outcome = loop {
        let frame = tokio::select! {
            biased;
            _ = disconnected.cancelled() => break Err(io::Error::other("sandbox writer disconnected")),
            Some(done) = running.join_next(), if !running.is_empty() => {
                match done {
                    Ok((id, Ok(terminal))) => {
                        jobs.remove(&id);
                        if let Some((send, event)) = terminal {
                            // A peer can immediately use this receipt to admit the next job.
                            send.send(event);
                        }
                        continue;
                    }
                    Ok((_, Err(error))) => break Err(error),
                    Err(error) => break Err(io::Error::other(error)),
                }
            }
            request = requests.recv() => request,
        };
        let request = match frame {
            Some(Ok(Some(request))) => request,
            Some(Err(error)) => break Err(error),
            _ => break Ok(false),
        };
        let guarded = matches!(&request, SandboxRequest::ExecuteOnReady { .. });
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        let terminal_launch = matches!(&request, SandboxRequest::ExecuteTerminal { .. });
        match request {
            SandboxRequest::Stop { generation: target } if target == generation => break Ok(true),
            SandboxRequest::Execute { id, plan } | SandboxRequest::ExecuteOnReady { id, plan }
                if sequence.admit(id) =>
            {
                if jobs.len() >= aleph_sandbox_provider_ipc::MAX_IN_FLIGHT_JOBS {
                    break Err(invalid(
                        "sandbox peer exceeded the per-generation job budget",
                    ));
                }
                #[cfg(any(target_os = "linux", target_os = "macos"))]
                let launch = if guarded {
                    use aleph_sandbox_provider_ipc::workspace_fd::RecordKind;
                    match descriptors.receive(RecordKind::Spawn, id) {
                        Ok(file) => Some(std::os::unix::net::UnixStream::from(
                            std::os::fd::OwnedFd::from(file),
                        )),
                        Err(error) => break Err(error),
                    }
                } else {
                    None
                };
                #[cfg(not(any(target_os = "linux", target_os = "macos")))]
                if guarded {
                    break Err(invalid("unsupported spawn rendezvous"));
                }
                let fixed = plan.mode == ExecutionMode::FixedJsonl;
                let workspace = if fixed {
                    #[cfg(target_os = "linux")]
                    {
                        use aleph_sandbox_provider_ipc::workspace_fd::RecordKind;
                        descriptors
                            .receive(RecordKind::Workspace, id)
                            .and_then(|file| {
                                plan.root
                                    .fixed_identity
                                    .ok_or_else(|| invalid("missing fixed workspace identity"))?
                                    .verify(&file, &plan.root.cwd)?;
                                Ok(Some(file))
                            })
                    }
                    #[cfg(not(target_os = "linux"))]
                    Err(invalid("fixed JSONL requires Linux"))
                } else {
                    Ok(None)
                };
                let now = Instant::now();
                let remaining = plan
                    .expires_at
                    .duration_since(std::time::SystemTime::now())
                    .unwrap_or_default()
                    .min(plan.timeout);
                let deadline = now
                    .checked_add(remaining)
                    .ok_or_else(|| invalid("sandbox execution deadline is out of range"))?;
                let control = Arc::new(ShellLifecycle::reporting(Reports {
                    id,
                    deadline,
                    observe_native: observations.is_some(),
                    out: out.clone(),
                    disconnected: disconnected.clone(),
                    #[cfg(target_os = "linux")]
                    descriptors: reports_descriptors.clone(),
                }));
                #[cfg(any(target_os = "linux", target_os = "macos"))]
                if let Some(endpoint) = launch {
                    control.require_spawn_confirmation(endpoint);
                }
                let (input, stdin) = mpsc::channel(2);
                let output = Output::new(id, out.clone(), disconnected.clone());
                jobs.insert(
                    id,
                    Job {
                        control: control.clone(),
                        input: Some(input),
                        terminal: None,
                        output: output.clone(),
                    },
                );
                let driver = driver.clone();
                let config = config.clone();
                running.spawn(async move {
                    let terminal =
                        run_job(driver, config, *plan, workspace, stdin, output, control).await;
                    (id, terminal)
                });
            }
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            SandboxRequest::ExecuteTerminal {
                id,
                root,
                identity,
                launch:
                    aleph_sandbox_provider_ipc::TerminalLaunch::GitObjectType {
                        repository,
                        object_id_hex_len,
                    },
                timeout,
                expires_at,
                max_output_bytes,
            }
            | SandboxRequest::ExecuteGitObjectType {
                id,
                root,
                identity,
                repository,
                object_id_hex_len,
                timeout,
                expires_at,
                max_output_bytes,
            } if sequence.admit(id) => {
                if terminal_launch
                    && (!offer_terminal
                        || driver.mode_preflight(ExecutionMode::GitObjectType)
                            != aleph_sandbox_provider_ipc::PreflightOutcome::PreconditionsChecked)
                {
                    break Err(invalid("terminal was not negotiated"));
                }
                if jobs.len() >= aleph_sandbox_provider_ipc::MAX_IN_FLIGHT_JOBS {
                    break Err(invalid(
                        "sandbox peer exceeded the per-generation job budget",
                    ));
                }
                #[cfg(target_os = "linux")]
                let workspace = descriptors.receive(
                    aleph_sandbox_provider_ipc::workspace_fd::RecordKind::Workspace,
                    id,
                );
                #[cfg(target_os = "macos")]
                let workspace =
                    aleph_sandbox_provider_ipc::git_workspace::WorkspaceIdentity::open(&root)
                        .map(|(_, file)| file);
                let (terminal, stdin) = if terminal_launch {
                    let (tx, rx) = mpsc::channel(1);
                    (Some(tx), git::Input::Terminal(rx))
                } else {
                    (
                        None,
                        git::Input::Pipe(descriptors.receive(
                            aleph_sandbox_provider_ipc::workspace_fd::RecordKind::GitReader,
                            id,
                        )),
                    )
                };
                let remaining = expires_at
                    .duration_since(std::time::SystemTime::now())
                    .unwrap_or_default()
                    .min(timeout);
                let deadline = Instant::now()
                    .checked_add(remaining)
                    .ok_or_else(|| invalid("sandbox execution deadline is out of range"))?;
                let control = Arc::new(ShellLifecycle::reporting(Reports {
                    id,
                    deadline,
                    observe_native: observations.is_some(),
                    out: out.clone(),
                    disconnected: disconnected.clone(),
                    #[cfg(target_os = "linux")]
                    descriptors: reports_descriptors.clone(),
                }));
                let output = Output::new(id, out.clone(), disconnected.clone());
                jobs.insert(
                    id,
                    Job {
                        control: control.clone(),
                        input: None,
                        terminal,
                        output: output.clone(),
                    },
                );
                let driver = driver.clone();
                let config = config.clone();
                running.spawn(async move {
                    let run = git::Run {
                        stdin,
                        root,
                        identity,
                        repository,
                        workspace,
                        object_id_hex_len,
                        deadline,
                        max_output_bytes,
                    };
                    let terminal =
                        git::execute(driver.as_ref(), &config, run, &output, &control).await;
                    (id, terminal)
                });
            }
            SandboxRequest::ExecuteTerminal { .. } => {
                break Err(invalid("unsupported terminal adapter"))
            }
            action @ (SandboxRequest::TerminalWrite { id, .. }
            | SandboxRequest::TerminalInterrupt { id, .. })
                if sequence.owns(id) =>
            {
                if let Some(job) = jobs.get(&id) {
                    if let Some(tx) = &job.terminal {
                        if tx.try_send(action).is_err() {
                            job.control.request_cancel();
                        }
                    }
                }
            }
            SandboxRequest::Cancel { id } if sequence.owns(id) => {
                if let Some(job) = jobs.get(&id) {
                    job.control.request_cancel();
                }
            }
            #[cfg(target_os = "linux")]
            SandboxRequest::InputClosed { id } if sequence.owns(id) => {
                if let Some(job) = jobs.get(&id) {
                    job.control.acknowledge_input_closed();
                }
            }
            SandboxRequest::OutputCredit { id, stream } if sequence.owns(id) => {
                if let Some(job) = jobs.get(&id) {
                    if job.output.credit(stream).available_permits() == 0 {
                        job.output.credit(stream).add_permits(1);
                    }
                }
            }
            SandboxRequest::Stdin { id, chunk } if sequence.owns(id) => {
                if let Some(job) = jobs.get(&id) {
                    job.feed(Some(chunk));
                }
            }
            SandboxRequest::StdinEof { id } if sequence.owns(id) => {
                if let Some(job) = jobs.get(&id) {
                    job.feed(None);
                }
            }
            _ => {}
        }
    };
    reader_task.abort();
    disconnected.cancel();
    for job in jobs.values() {
        job.control.request_cancel();
    }
    let cleanup = tokio::time::timeout(CLEANUP_LIMIT, async {
        let mut confirmed = true;
        while let Some(done) = running.join_next().await {
            confirmed &= matches!(done, Ok((_, Ok(_))));
        }
        confirmed && cleanup_confirmed(jobs.values().map(|job| job.control.as_ref()))
    })
    .await;
    let result = match (outcome, cleanup) {
        (Ok(true), Ok(true)) => out
            .control
            .send(SandboxEvent::Stopped { generation })
            .await
            .map_err(io::Error::other),
        (Ok(false), Ok(true)) => Ok(()),
        (Err(error), _) => Err(error),
        _ => Err(io::Error::other(
            "sandbox provider cleanup did not complete",
        )),
    };
    drop(jobs);
    drop(out);
    if result.is_ok() {
        let _ = tokio::time::timeout(Duration::from_secs(1), writer_task).await;
    } else {
        writer_task.abort();
    }
    result
}

// A joined supervisor only proves that supervision ended. A Stopped receipt
// also attests that no outstanding job still has an unreaped child.
fn cleanup_confirmed<'a>(jobs: impl IntoIterator<Item = &'a ShellLifecycle>) -> bool {
    jobs.into_iter().all(ShellLifecycle::settled)
}

struct Job {
    control: Arc<ShellLifecycle>,
    input: Option<mpsc::Sender<Option<StreamChunk>>>,
    terminal: Option<mpsc::Sender<SandboxRequest>>,
    output: Output,
}

impl Job {
    fn feed(&self, chunk: Option<StreamChunk>) {
        if let Some(input) = &self.input {
            if !self
                .output
                .input_credit
                .swap(false, std::sync::atomic::Ordering::AcqRel)
                || input.try_send(chunk).is_err()
            {
                self.control.request_cancel();
            }
        }
    }
}

#[derive(Clone)]
struct Output {
    id: ExecutionId,
    out: Outbound<SandboxEvent>,
    stdout: Arc<Semaphore>,
    stderr: Arc<Semaphore>,
    input_credit: Arc<std::sync::atomic::AtomicBool>,
    disconnected: CancellationToken,
}

impl Output {
    fn new(id: ExecutionId, out: Outbound<SandboxEvent>, disconnected: CancellationToken) -> Self {
        Self {
            id,
            out,
            stdout: Arc::new(Semaphore::new(1)),
            stderr: Arc::new(Semaphore::new(1)),
            input_credit: Default::default(),
            disconnected,
        }
    }

    fn credit(&self, stream: OutputStream) -> &Semaphore {
        match stream {
            OutputStream::Stdout => &self.stdout,
            OutputStream::Stderr => &self.stderr,
        }
    }

    async fn bytes(&self, stream: OutputStream, chunk: StreamChunk, live: bool) -> io::Result<()> {
        tokio::select! {
            biased;
            _ = self.disconnected.cancelled() => Err(io::Error::other("sandbox parent disconnected")),
            result = async {
                self.credit(stream).acquire().await.map_err(io::Error::other)?.forget();
                let id = self.id;
                self.out.data.send(if live { SandboxEvent::LiveOutput { id, stream, chunk } } else { SandboxEvent::Output { id, stream, chunk } }).await.map_err(io::Error::other)
            } => result,
        }
    }

    async fn eof(&self, stream: OutputStream) -> io::Result<()> {
        self.out
            .data
            .send(SandboxEvent::OutputEof {
                id: self.id,
                stream,
            })
            .await
            .map_err(io::Error::other)
    }

    async fn request_stdin(&self) -> io::Result<()> {
        self.input_credit
            .store(true, std::sync::atomic::Ordering::Release);
        self.out
            .control
            .send(SandboxEvent::StdinCredit { id: self.id })
            .await
            .map_err(io::Error::other)
    }
}

type PendingTerminal = (mpsc::OwnedPermit<SandboxEvent>, SandboxEvent);

async fn run_job(
    driver: Arc<dyn OsSandboxDriverTrait>,
    config: Arc<aleph_sandbox_provider_ipc::config::NativeSandboxConfig>,
    plan: ExecutionPlan,
    workspace: io::Result<Option<File>>,
    mut stdin: mpsc::Receiver<Option<StreamChunk>>,
    output: Output,
    control: Arc<ShellLifecycle>,
) -> io::Result<Option<PendingTerminal>> {
    #[cfg(target_os = "macos")]
    let _ = config;
    let result = async {
        let workspace = workspace.map_err(|error| SandboxError::CapabilityDenied { reason: error.to_string() })?;
        #[cfg(not(target_os = "macos"))]
        check_protected_read_roots(&plan, &config, driver.platform())?;
        validate(&plan, driver.as_ref())?;
        let remaining = control.remaining(plan.timeout);
        let deadline = Instant::now() + remaining;
        if remaining.is_zero() { return Err(timeout_before_spawn(plan.timeout)); }
        if plan.mode == ExecutionMode::Managed {
            let profile = driver.profile_for(&plan.capabilities, &plan.root.policy_root)?;
            return run_managed(driver.as_ref(), &plan, &profile, &mut stdin, &output, &control).await;
        }
        let input = if plan.stdin == StdinMode::Credited {
            tokio::select! {
                biased;
                _ = control.cancelled() => return Err(control.cancel_before_spawn()),
                result = tokio::time::timeout_at(deadline, collect_input(&output, &mut stdin, plan.stdin_bytes)) => {
                    Some(result.map_err(|_| timeout_before_spawn(plan.timeout))?.map_err(|error| SandboxError::Io(error.to_string()))?)
                }
            }
        } else { None };
        let execute = async {
            #[cfg(not(target_os = "macos"))]
            if plan.stdin == StdinMode::Credited {
                check_protected_read_roots(&plan, &config, driver.platform())?;
            }
            let profile = driver.profile_for(&plan.capabilities, &plan.root.policy_root)?;
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() { return Err(timeout_before_spawn(plan.timeout)); }
            #[cfg(target_os = "linux")]
            if let Some(workspace) = &workspace {
                use aleph_sandbox_provider_ipc::workspace_fd::WorkspaceIdentity;
                let identity: WorkspaceIdentity = plan.root.fixed_identity.expect("validated fixed identity");
                identity.verify(workspace, &plan.root.cwd).map_err(|error| SandboxError::CapabilityDenied { reason: error.to_string() })?;
                return driver.run_fixed_jsonl(workspace, &profile, remaining, plan.max_output_bytes, &control).await;
            }
            #[cfg(not(target_os = "linux"))]
            let _ = workspace;
            driver.run(&plan.program, &plan.args, &plan.env, input.as_deref(), &plan.root.cwd, &profile, remaining, plan.max_output_bytes, Some(&control)).await
        };
        if plan.live_output {
            let (stdout, stdout_events) = mpsc::channel(1);
            let (stderr, stderr_events) = mpsc::channel(1);
            let execution = LIVE_TAIL.scope(Arc::new(LiveTail::reporter([stdout, stderr], output.id, output.out.control.clone())), execute);
            let pump = |stream, mut receiver: mpsc::Receiver<StreamChunk>| {
                let output = &output;
                let control = &control;
                async move {
                    tokio::select! {
                        biased;
                        _ = control.cancelled() => {},
                        _ = async {
                            while let Some(chunk) = receiver.recv().await {
                                if output.bytes(stream, chunk, true).await.is_err() { break; }
                            }
                        } => {},
                    }
                }
            };
            tokio::join!(execution, pump(OutputStream::Stdout, stdout_events), pump(OutputStream::Stderr, stderr_events)).0
        } else { execute.await }
    }.await;
    if !control.settled() {
        return Err(io::Error::other("sandbox job cleanup is unconfirmed"));
    }
    prepare_terminal(
        result,
        &output,
        &control,
        plan.mode == ExecutionMode::Managed,
    )
    .await
}

// Seatbelt represents protected locations as explicit denies in its launch profile.
#[cfg(not(target_os = "macos"))]
fn check_protected_read_roots(
    plan: &ExecutionPlan,
    config: &aleph_sandbox_provider_ipc::config::NativeSandboxConfig,
    platform: &'static str,
) -> Result<(), SandboxError> {
    let roots = [&plan.root.policy_root, &plan.root.cwd]
        .into_iter()
        .chain(&plan.capabilities.fs_read)
        .chain(&plan.capabilities.fs_write)
        .map(PathBuf::as_path);
    check_protected_read_paths(roots, config, platform)
}

#[cfg(not(target_os = "macos"))]
fn check_protected_read_paths<'a>(
    roots: impl Iterator<Item = &'a std::path::Path>,
    config: &aleph_sandbox_provider_ipc::config::NativeSandboxConfig,
    platform: &'static str,
) -> Result<(), SandboxError> {
    aleph_sandbox_provider_ipc::protected_paths::check_protected_read_paths(roots, config).map_err(
        |reason| SandboxError::UnsupportedPolicy {
            platform,
            feature: "protected_read_paths".into(),
            reason: reason.into(),
        },
    )
}

fn validate(plan: &ExecutionPlan, driver: &dyn OsSandboxDriverTrait) -> Result<(), SandboxError> {
    if !aleph_sandbox_provider_ipc::execution_modes().contains(&plan.mode) {
        return Err(SandboxError::UnsupportedPolicy {
            platform: driver.platform(),
            feature: format!("{:?}", plan.mode),
            reason: "execution mode unavailable".into(),
        });
    }
    if plan.mode == ExecutionMode::GitObjectType {
        return Err(SandboxError::CapabilityDenied {
            reason: "Git object type requires its fixed execution envelope".into(),
        });
    }
    driver.execution_preflight()?;
    if plan.mode == ExecutionMode::Managed {
        driver.managed_spawn_preflight()?;
        if plan.capabilities.spawn_subprocess {
            return Err(SandboxError::CapabilityDenied {
                reason: "managed process permits subprocesses".into(),
            });
        }
    }
    if plan.stdin == StdinMode::None && plan.stdin_bytes != 0 {
        return Err(SandboxError::CapabilityDenied {
            reason: "stdin length without a credited stream".into(),
        });
    }
    #[cfg(target_os = "linux")]
    if plan.mode == ExecutionMode::FixedJsonl {
        use aleph_sandbox_provider_ipc::{
            capabilities::NetworkPolicy,
            linux_preflight::{JSONL_ARGS, JSONL_PROGRAM},
        };
        if plan.stdin != StdinMode::None
            || plan.root.policy_root != plan.root.cwd
            || plan.program != JSONL_PROGRAM
            || !plan.args.iter().map(String::as_str).eq(JSONL_ARGS)
            || !plan.env.is_empty()
            || plan.capabilities.spawn_subprocess
            || !plan.capabilities.fs_read.is_empty()
            || !plan.capabilities.fs_write.is_empty()
            || !matches!(plan.capabilities.network, NetworkPolicy::None)
        {
            return Err(SandboxError::CapabilityDenied {
                reason: "not the approved fixed JSONL plan".into(),
            });
        }
    }
    Ok(())
}

async fn collect_input(
    output: &Output,
    stdin: &mut mpsc::Receiver<Option<StreamChunk>>,
    expected: usize,
) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    loop {
        output.request_stdin().await?;
        match stdin.recv().await {
            Some(Some(chunk)) => {
                let chunk = chunk.into_bytes();
                if chunk.len() > expected.saturating_sub(bytes.len()) {
                    return Err(invalid("stdin exceeds its declared length"));
                }
                bytes.extend_from_slice(&chunk);
            }
            Some(None) if bytes.len() == expected => return Ok(bytes),
            _ => return Err(invalid("stdin ended before its declared length")),
        }
    }
}

async fn run_managed(
    driver: &dyn OsSandboxDriverTrait,
    plan: &ExecutionPlan,
    profile: &crate::sandbox::driver::OsSandboxProfile,
    stdin: &mut mpsc::Receiver<Option<StreamChunk>>,
    output: &Output,
    control: &ShellLifecycle,
) -> Result<SandboxOutput, SandboxError> {
    if control.cancellation_requested() {
        return Err(control.cancel_before_spawn());
    }
    let child = driver
        .spawn_managed(
            &plan.program,
            &plan.args,
            &plan.env,
            &plan.root.cwd,
            profile,
            Some(control),
        )
        .await?;
    supervise_managed(child, stdin, output, control).await
}

async fn supervise_managed(
    mut child: crate::sandbox::managed::ManagedChild,
    stdin: &mut mpsc::Receiver<Option<StreamChunk>>,
    output: &Output,
    control: &ShellLifecycle,
) -> Result<SandboxOutput, SandboxError> {
    let input_finished = CancellationToken::new();
    let id = output.id;
    let service_pid = child.process.service_pid();
    let pipes = child.process.take_stdio();
    if tokio::select! {
        biased;
        _ = control.cancelled() => true,
        result = output.out.control.send(SandboxEvent::Ready { id, service_pid: Some(service_pid) }) => result.is_err(),
    } {
        control.request_cancel();
    }
    let drain = async {
        let (stdout, stderr) = tokio::join!(
            pump_pipe(pipes.stdout, output, OutputStream::Stdout, control),
            pump_pipe(pipes.stderr, output, OutputStream::Stderr, control),
        );
        stdout.and(stderr)
    };
    let input = async {
        let feed = async {
            if let Some(mut writer) = pipes.stdin {
                loop {
                    output.request_stdin().await?;
                    match stdin.recv().await {
                        Some(Some(chunk)) => writer.write_all(&chunk.into_bytes()).await?,
                        _ => return writer.shutdown().await,
                    }
                }
            }
            Ok::<(), io::Error>(())
        };
        tokio::select! {
            _ = input_finished.cancelled() => {},
            _ = control.cancelled() => {},
            _ = feed => {},
        }
    };
    let wait = async {
        let result = tokio::select! {
            biased;
            _ = control.cancelled() => {
                let _ = child.process.start_kill();
                match tokio::time::timeout(Duration::from_secs(2), child.process.wait()).await {
                    Ok(result) => result,
                    Err(error) => Err(io::Error::other(error)),
                }
            }
            result = child.process.wait() => result,
        };
        input_finished.cancel();
        match result {
            Ok(exit) => {
                control.reaped(control.cancellation_requested());
                // Exit proof follows Ready on the control lane independently
                // of outstanding output credit and stream EOF.
                tokio::select! {
                    _ = output.disconnected.cancelled() => {},
                    _ = output.out.control.send(SandboxEvent::ManagedReaped { id, exit_code: exit.code }) => {},
                }
                Ok(exit)
            }
            Err(error) => {
                control.request_cancel();
                Err(error)
            }
        }
    };
    let (exit, drain, _) = tokio::join!(wait, drain, input);
    let exit = exit.map_err(|error| SandboxError::ExecutionFailed(error.to_string()))?;
    drain.map_err(|error| SandboxError::Io(error.to_string()))?;
    Ok(SandboxOutput {
        exit_code: exit.code,
        ..Default::default()
    })
}

async fn pump_pipe<R: AsyncRead + Unpin>(
    pipe: Option<R>,
    output: &Output,
    stream: OutputStream,
    control: &ShellLifecycle,
) -> io::Result<()> {
    let drain = async {
        if let Some(mut pipe) = pipe {
            let mut buffer = vec![0; MAX_STREAM_BYTES];
            loop {
                let n = pipe.read(&mut buffer).await?;
                if n == 0 {
                    break;
                }
                output
                    .bytes(stream, StreamChunk::new(buffer[..n].to_vec())?, false)
                    .await?;
            }
        }
        Ok::<(), io::Error>(())
    };
    let result = tokio::select! {
        biased;
        _ = control.cancelled() => Ok(()),
        result = drain => result,
    };
    if result.is_err() {
        control.request_cancel();
    }
    let eof = tokio::select! {
        _ = output.disconnected.cancelled() => Ok(()),
        result = output.eof(stream) => result,
    };
    result.and(eof)
}

async fn prepare_terminal(
    result: Result<SandboxOutput, SandboxError>,
    output: &Output,
    control: &ShellLifecycle,
    managed: bool,
) -> io::Result<Option<PendingTerminal>> {
    if output.disconnected.is_cancelled() {
        return Ok(None);
    }
    let (stdout, stderr, completion) = completion(result, control);
    let send = async {
        if !managed {
            let stream_bytes = |stream, bytes: Vec<u8>| async move {
                for chunk in bytes.chunks(MAX_STREAM_BYTES) {
                    output
                        .bytes(stream, StreamChunk::new(chunk.to_vec())?, false)
                        .await?;
                }
                output.eof(stream).await
            };
            tokio::try_join!(
                stream_bytes(OutputStream::Stdout, stdout),
                stream_bytes(OutputStream::Stderr, stderr)
            )?;
        }
        let send = output
            .out
            .data
            .clone()
            .reserve_owned()
            .await
            .map_err(io::Error::other)?;
        Ok(Some((
            send,
            SandboxEvent::Finished {
                id: output.id,
                completion,
            },
        )))
    };
    tokio::select! {
        biased;
        _ = output.disconnected.cancelled() => Ok(None),
        result = send => result,
    }
}

fn completion(
    result: Result<SandboxOutput, SandboxError>,
    control: &ShellLifecycle,
) -> (Vec<u8>, Vec<u8>, Completion) {
    let mut completion = Completion {
        stopped: control.stopped(),
        spawned: control.was_spawned(),
        reaped: control.was_reaped(),
        native: control.native_evidence(),
        ..Default::default()
    };
    match result {
        Ok(output) => {
            completion.exit_code = output.exit_code;
            completion.signal = output.signal;
            completion.stdout_truncated_bytes = output.stdout_truncated_bytes;
            completion.stderr_truncated_bytes = output.stderr_truncated_bytes;
            completion.duration_ms = output.duration_ms;
            completion.drain_incomplete = output.drain_incomplete;
            (output.stdout, output.stderr, completion)
        }
        Err(SandboxError::Timeout {
            elapsed_ms,
            partial_stdout,
            partial_stderr,
            drain_incomplete,
        }) => {
            completion.error = Some(ExecutionFailure::Timeout { elapsed_ms });
            completion.drain_incomplete = drain_incomplete;
            (partial_stdout, partial_stderr, completion)
        }
        Err(error) => {
            completion.error = Some(match error {
                SandboxError::Disabled => ExecutionFailure::Disabled,
                SandboxError::BackendUnavailable { reason, .. } => {
                    ExecutionFailure::BackendUnavailable { reason }
                }
                SandboxError::CapabilityDenied { reason } => {
                    ExecutionFailure::CapabilityDenied { reason }
                }
                SandboxError::ProfileGeneration(reason) => {
                    ExecutionFailure::ProfileGeneration { reason }
                }
                SandboxError::Io(reason) => ExecutionFailure::Io { reason },
                SandboxError::UnsupportedPolicy {
                    feature, reason, ..
                } => ExecutionFailure::UnsupportedPolicy { feature, reason },
                SandboxError::ExecutionFailed(reason) => {
                    ExecutionFailure::ExecutionFailed { reason }
                }
                error => ExecutionFailure::Other {
                    reason: error.to_string(),
                },
            });
            (Vec::new(), Vec::new(), completion)
        }
    }
}

fn timeout_before_spawn(timeout: Duration) -> SandboxError {
    SandboxError::Timeout {
        elapsed_ms: timeout.as_millis().try_into().unwrap_or(u64::MAX),
        partial_stdout: Vec::new(),
        partial_stderr: Vec::new(),
        drain_incomplete: false,
    }
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sandbox::managed::{ManagedChild, TokioManagedProcess};
    use std::process::Stdio;
    use tokio::process::Command;

    #[test]
    fn stopped_requires_reap_evidence_for_every_outstanding_child() {
        let first = ShellLifecycle::default();
        let other = ShellLifecycle::default();
        first.spawn(|| Ok(())).unwrap();
        first.request_cancel();
        assert!(!cleanup_confirmed([&other, &first]));
        first.reaped(true);
        assert!(cleanup_confirmed([&other, &first]));
    }

    #[tokio::test]
    async fn managed_os_wait_precedes_credited_stdout_stderr_and_eof() {
        let id = ExecutionId {
            generation: 1,
            sequence: 1,
        };
        let (out, frames) = outbound();
        let (writer, mut reader) = tokio::io::duplex(1024);
        let writer = tokio::spawn(frames.write_to(writer));
        let output = Output::new(id, out, CancellationToken::new());
        output
            .credit(OutputStream::Stdout)
            .acquire()
            .await
            .unwrap()
            .forget();
        output
            .credit(OutputStream::Stderr)
            .acquire()
            .await
            .unwrap()
            .forget();
        let control = ShellLifecycle::default();
        let (_send, mut stdin) = mpsc::channel(1);
        #[cfg(windows)]
        let (program, args) = (
            "cmd.exe",
            ["/C", "echo stdout& echo stderr 1>&2& exit /b 17"],
        );
        #[cfg(not(windows))]
        let (program, args) = ("/bin/sh", ["-c", "echo stdout; echo stderr >&2; exit 17"]);
        let mut command = Command::new(program);
        command
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let child = control
            .spawn(|| {
                command
                    .spawn()
                    .map_err(|error| SandboxError::Io(error.to_string()))
            })
            .unwrap();
        let pid = child.id().unwrap();
        let child = ManagedChild {
            process: Box::new(TokioManagedProcess::new(child).unwrap()),
            keepalive: None,
        };
        let run = supervise_managed(child, &mut stdin, &output, &control);
        let frames = async {
            assert!(
                matches!(read_frame(&mut reader).await.unwrap(), Some(SandboxEvent::Ready { id: actual, service_pid: Some(actual_pid) }) if actual == id && actual_pid == pid)
            );
            assert!(
                matches!(read_frame(&mut reader).await.unwrap(), Some(SandboxEvent::ManagedReaped { id: actual, exit_code: Some(17) }) if actual == id)
            );
            for stream in [OutputStream::Stdout, OutputStream::Stderr] {
                output.credit(stream).add_permits(1);
            }
            let mut eof = [false; 2];
            let mut bytes = [Vec::new(), Vec::new()];
            while eof != [true; 2] {
                match read_frame(&mut reader).await.unwrap().unwrap() {
                    SandboxEvent::Output {
                        id: actual,
                        stream,
                        chunk,
                    } => {
                        assert_eq!(actual, id);
                        let i = usize::from(stream == OutputStream::Stderr);
                        assert!(!eof[i]);
                        bytes[i].extend(chunk.into_bytes());
                        output.credit(stream).add_permits(1);
                    }
                    SandboxEvent::OutputEof { id: actual, stream } => {
                        assert_eq!(actual, id);
                        let i = usize::from(stream == OutputStream::Stderr);
                        assert!(!eof[i]);
                        eof[i] = true;
                    }
                    event => panic!("unexpected managed event: {event:?}"),
                }
            }
            assert!(bytes[0].starts_with(b"stdout") && bytes[1].starts_with(b"stderr"));
        };
        let (result, ()) =
            tokio::time::timeout(Duration::from_secs(5), async { tokio::join!(run, frames) })
                .await
                .unwrap();
        assert_eq!(result.unwrap().exit_code, Some(17));
        writer.abort();
    }
}
