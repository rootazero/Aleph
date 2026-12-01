use std::collections::HashMap;
use std::io;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aleph_sandbox_provider_ipc::{
    execution_modes,
    queue::{outbound, Outbound},
    read_frame, write_frame, ExecutionId, ExecutionMode, ExecutionPlan, SandboxEvent,
    SandboxRequest, PROTOCOL_VERSION, PROVIDER_ID,
};
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, oneshot};
use tokio::time::{self, Instant};
use tokio_util::sync::CancellationToken;

use crate::gateway::pty::provider_install::{resolve_sandbox_provider, InstalledTerminalProvider};

const HELLO_WAIT: Duration = Duration::from_secs(3);
const CONFIG_WAIT: Duration = Duration::from_secs(5);
const STOP_WAIT: Duration = Duration::from_secs(3);
const CHILD_WAIT: Duration = Duration::from_secs(2);
const CALLS: usize = 16;

pub(super) struct Connection {
    pub generation: u64,
    pub out: Outbound<SandboxRequest>,
    sequence: tokio::sync::Mutex<u64>,
    jobs: Mutex<HashMap<ExecutionId, JobRoute>>,
    pub closed: CancellationToken,
    #[cfg(target_os = "linux")]
    descriptors: aleph_sandbox_provider_ipc::workspace_fd::DescriptorSocket,
}

struct JobRoute {
    events: mpsc::Sender<JobEvent>,
    fixed: bool,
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
    finished: bool,
}

impl Job {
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
        // Keep the admitted route until terminal evidence. Drain its stream
        // credits and any attached descriptor even after the caller leaves.
        tokio::spawn(async move {
            tokio::select! {
                _ = connection.closed.cancelled() => return,
                _ = connection.out.control.send(SandboxRequest::Cancel { id }) => {},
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
    pub async fn execute<A>(
        self: &Arc<Self>,
        mut plan: ExecutionPlan,
        deadline: Instant,
        #[cfg(target_os = "linux")] workspace: Option<&std::fs::File>,
        admit: impl FnOnce() -> io::Result<A>,
    ) -> io::Result<Job> {
        let mut sequence = time::timeout_at(deadline, self.sequence.lock())
            .await
            .map_err(io::Error::other)?;
        let send = time::timeout_at(deadline, self.out.control.reserve())
            .await
            .map_err(io::Error::other)?
            .map_err(|_| closed())?;
        let _admission = admit()?;
        let next = sequence
            .checked_add(1)
            .ok_or_else(|| io::Error::other("sandbox execution sequence exhausted"))?;
        let id = ExecutionId {
            generation: self.generation,
            sequence: next,
        };
        let (events, events_rx) = mpsc::channel(8);
        let mut jobs = self.jobs.lock().unwrap_or_else(|error| error.into_inner());
        if self.closed.is_cancelled() {
            return Err(closed());
        }
        if jobs.len() >= CALLS {
            return Err(io::Error::other("sandbox execution capacity exhausted"));
        }
        plan.timeout = deadline.saturating_duration_since(Instant::now());
        if plan.timeout.is_zero() {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "sandbox execution deadline elapsed",
            ));
        }
        plan.expires_at = std::time::SystemTime::now()
            .checked_add(plan.timeout)
            .ok_or_else(|| io::Error::other("sandbox execution deadline is out of range"))?;
        #[cfg(target_os = "linux")]
        if let Some(workspace) = workspace {
            use aleph_sandbox_provider_ipc::workspace_fd::RecordKind;
            self.descriptors
                .send(RecordKind::Workspace, id, workspace)?;
        }
        jobs.insert(
            id,
            JobRoute {
                events,
                fixed: plan.mode == ExecutionMode::FixedJsonl,
            },
        );
        *sequence = next;
        send.send(SandboxRequest::Execute {
            id,
            plan: Box::new(plan),
        });
        Ok(Job {
            id,
            events: events_rx,
            connection: self.clone(),
            finished: false,
        })
    }

    fn route(&self, event: SandboxEvent) -> io::Result<()> {
        let id = match &event {
            SandboxEvent::Ready { id, .. }
            | SandboxEvent::InputRetired { id }
            | SandboxEvent::LiveOutput { id, .. }
            | SandboxEvent::LivePid { id, .. }
            | SandboxEvent::StdinCredit { id }
            | SandboxEvent::Output { id, .. }
            | SandboxEvent::OutputEof { id, .. }
            | SandboxEvent::Finished { id, .. } => *id,
            _ => return Err(io::Error::other("unexpected sandbox provider event")),
        };
        if id.generation != self.generation || id.sequence == 0 {
            return Err(io::Error::other(
                "sandbox event generation or sequence mismatch",
            ));
        }
        let mut jobs = self.jobs.lock().unwrap_or_else(|error| error.into_inner());
        let Some(job) = jobs.get(&id) else {
            return Ok(());
        };
        #[cfg(target_os = "linux")]
        let fixed_input = if job.fixed && matches!(&event, SandboxEvent::Ready { .. }) {
            use aleph_sandbox_provider_ipc::workspace_fd::RecordKind;
            Some(self.descriptors.receive(RecordKind::FixedStdin, id)?)
        } else {
            None
        };
        let terminal = matches!(&event, SandboxEvent::Finished { .. });
        let delivery = job.events.try_send(JobEvent {
            event,
            #[cfg(target_os = "linux")]
            fixed_input,
        });
        if matches!(delivery, Err(mpsc::error::TrySendError::Full(_))) {
            return Err(io::Error::other(
                "sandbox provider exceeded per-execution credit",
            ));
        }
        if terminal {
            jobs.remove(&id);
        }
        Ok(())
    }
}

pub(super) async fn serve(
    generation: u64,
    config: aleph_sandbox_provider_ipc::config::NativeSandboxConfig,
    stop: CancellationToken,
    ready: oneshot::Sender<Result<Arc<Connection>, String>>,
) -> Result<(), String> {
    let verification = tokio::task::spawn_blocking(|| {
        let server = std::env::current_exe().map_err(|error| error.to_string())?;
        resolve_sandbox_provider(&server).map_err(|error| error.to_string())
    });
    let installed = tokio::select! {
        biased;
        _ = stop.cancelled() => {
            let _ = ready.send(Err("sandbox provider closed during artifact verification".into()));
            return Ok(());
        }
        result = verification => result.map_err(|error| error.to_string()).and_then(|result| result),
    };
    let mut child = match installed
        .and_then(|installed| spawn(generation, &installed).map_err(|error| error.to_string()))
    {
        Ok(child) => child,
        Err(error) => {
            let _ = ready.send(Err(error.clone()));
            return Err(error);
        }
    };
    let mut reader = child.process.stdout.take().expect("piped sandbox stdout");
    let mut writer = child.process.stdin.take().expect("piped sandbox stdin");
    let handshake = async {
        let hello = time::timeout(HELLO_WAIT, read_frame::<_, SandboxEvent>(&mut reader))
            .await
            .map_err(io::Error::other)??;
        match hello {
            Some(SandboxEvent::Hello {
                provider,
                protocol,
                generation: reported,
                modes,
            }) if provider == PROVIDER_ID
                && protocol == PROTOCOL_VERSION
                && reported == generation
                && modes == execution_modes() => {}
            _ => {
                return Err(io::Error::other(
                    "sandbox provider identity, protocol, generation or modes mismatch",
                ))
            }
        }
        time::timeout(CONFIG_WAIT, async {
            write_frame(
                &mut writer,
                &SandboxRequest::Configure { generation, config },
            )
            .await?;
            match read_frame::<_, SandboxEvent>(&mut reader).await? {
                Some(SandboxEvent::Configured {
                    generation: reported,
                }) if reported == generation => Ok(()),
                _ => Err(io::Error::other(
                    "sandbox provider configuration receipt mismatch",
                )),
            }
        })
        .await
        .map_err(io::Error::other)?
    };
    let handshake = tokio::select! {
        biased;
        _ = stop.cancelled() => Err(io::Error::new(io::ErrorKind::Interrupted, "sandbox provider closed during startup")),
        result = handshake => result,
    };
    if let Err(error) = handshake {
        let _ = ready.send(Err(error.to_string()));
        drop(writer);
        let cleanup = reap(&mut child.process, true).await;
        return if stop.is_cancelled() {
            cleanup
        } else {
            cleanup.and(Err(error.to_string()))
        };
    }

    let (out, frames) = outbound();
    let connection = Arc::new(Connection {
        generation,
        out,
        sequence: Default::default(),
        jobs: Default::default(),
        closed: CancellationToken::new(),
        #[cfg(target_os = "linux")]
        descriptors: child.descriptors,
    });
    let mut writer_task = tokio::spawn(frames.write_to(writer));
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
        result = &mut reader_task => Err(format!("sandbox provider reader disconnected: {result:?}")),
        result = &mut writer_task => Err(format!("sandbox provider writer disconnected: {result:?}")),
    };
    connection.closed.cancel();
    connection
        .jobs
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .clear();
    reader_task.abort();
    writer_task.abort();
    let reaped = reap(&mut child.process, false).await;
    outcome.and(reaped)
}

struct Spawned {
    process: Child,
    #[cfg(target_os = "linux")]
    descriptors: aleph_sandbox_provider_ipc::workspace_fd::DescriptorSocket,
}

fn spawn(generation: u64, installed: &InstalledTerminalProvider) -> io::Result<Spawned> {
    let mut command = Command::new(&installed.executable);
    command.args(["serve", &generation.to_string()]);
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(target_os = "linux")]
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
    installed.revalidate().map_err(io::Error::other)?;
    let process = command.spawn()?;
    #[cfg(target_os = "linux")]
    drop(child_socket);
    Ok(Spawned {
        process,
        #[cfg(target_os = "linux")]
        descriptors,
    })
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
