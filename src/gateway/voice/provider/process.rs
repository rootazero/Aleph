use std::collections::HashMap;
use std::io;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aleph_voice_provider_ipc::{
    read_frame, write_frame, Command, Operation, Reply, PROTOCOL_VERSION,
};
use tokio::process::{Child, ChildStdin, ChildStdout};
use tokio::sync::{mpsc, watch, Notify, OwnedSemaphorePermit, Semaphore};
use tokio::time::{self, Instant};
use tokio_util::sync::CancellationToken;

#[cfg(windows)]
use crate::gateway::pty::provider::windows_job::ManagedJob;
use crate::gateway::pty::provider_install::{resolve_voice_provider, InstalledTerminalProvider};

use super::{VoiceProviderError, VoiceProviderSupervisor};

const CONTROL_TIMEOUT: Duration = Duration::from_secs(3);
const IDLE_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_OPERATIONS: usize = 8;
const QUEUE_CAPACITY: usize = 8;

#[derive(Clone, Copy)]
enum ProcessState {
    Starting,
    Ready,
    Exited { reaped: bool },
}

struct Requests {
    pending: HashMap<u64, mpsc::Sender<Reply>>,
    last_activity: Instant,
}

pub(super) struct VoiceWorker {
    pub(super) generation: u64,
    pub(super) stop: CancellationToken,
    state: watch::Sender<ProcessState>,
    commands: mpsc::Sender<Command>,
    requests: Mutex<Requests>,
    changed: Notify,
    slots: Arc<Semaphore>,
    next_id: AtomicU64,
}

impl VoiceWorker {
    pub(super) fn spawn(owner: Arc<VoiceProviderSupervisor>, generation: u64) -> Arc<Self> {
        let (commands, input) = mpsc::channel(QUEUE_CAPACITY);
        let worker = Arc::new(Self {
            generation,
            stop: CancellationToken::new(),
            state: watch::Sender::new(ProcessState::Starting),
            commands,
            requests: Mutex::new(Requests {
                pending: HashMap::new(),
                last_activity: Instant::now(),
            }),
            changed: Notify::new(),
            slots: Arc::new(Semaphore::new(MAX_OPERATIONS)),
            next_id: AtomicU64::new(0),
        });
        let running = worker.clone();
        tokio::spawn(async move { running.run(owner, input).await });
        worker
    }

    pub(super) async fn ready(&self) -> Result<(), VoiceProviderError> {
        let mut state = self.state.subscribe();
        loop {
            let current = *state.borrow_and_update();
            match current {
                ProcessState::Ready if !self.stop.is_cancelled() => return Ok(()),
                ProcessState::Starting if !self.stop.is_cancelled() => {}
                ProcessState::Exited { .. } => return Err(VoiceProviderError::Unavailable),
                _ => return Err(VoiceProviderError::Cancelled),
            }
            tokio::select! {
                biased;
                _ = self.stop.cancelled() => return Err(VoiceProviderError::Cancelled),
                _ = state.changed() => {}
            }
        }
    }

    pub(super) async fn wait_for_exit(&self) -> Result<(), VoiceProviderError> {
        let mut state = self.state.subscribe();
        loop {
            if let ProcessState::Exited { reaped } = *state.borrow_and_update() {
                return if reaped {
                    Ok(())
                } else {
                    Err(VoiceProviderError::ReapFailed)
                };
            }
            let _ = state.changed().await;
        }
    }

    fn requests(&self) -> std::sync::MutexGuard<'_, Requests> {
        self.requests.lock().unwrap_or_else(|err| err.into_inner())
    }

    pub(super) async fn invoke(
        self: &Arc<Self>,
        operation: Operation,
    ) -> Result<Exchange, VoiceProviderError> {
        let permit = self
            .slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| VoiceProviderError::Busy)?;
        let id = self
            .next_id
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
            .map_err(|_| VoiceProviderError::Unavailable)?;
        let (sender, replies) = mpsc::channel(QUEUE_CAPACITY);
        {
            let mut requests = self.requests();
            if self.stop.is_cancelled() {
                return Err(VoiceProviderError::Cancelled);
            }
            requests.pending.insert(id, sender);
            requests.last_activity = Instant::now();
        }
        self.changed.notify_one();
        let exchange = Exchange {
            worker: self.clone(),
            id,
            replies,
            finished: false,
            _permit: permit,
        };
        self.send(Command::Invoke {
            generation: self.generation,
            id,
            operation,
        })
        .await?;
        Ok(exchange)
    }

    async fn send(&self, command: Command) -> Result<(), VoiceProviderError> {
        tokio::select! {
            biased;
            _ = self.stop.cancelled() => Err(VoiceProviderError::Cancelled),
            result = self.commands.send(command) => result.map_err(|_| VoiceProviderError::Unavailable),
        }
    }

    async fn run(
        self: Arc<Self>,
        owner: Arc<VoiceProviderSupervisor>,
        input: mpsc::Receiver<Command>,
    ) {
        let reaped = match self.launch().await {
            Ok(mut process) => {
                if owner.worker_ready(self.generation) {
                    self.state.send_replace(ProcessState::Ready);
                }
                let mut reader = tokio::spawn(self.clone().read_replies(process.stdout));
                let mut writer = tokio::spawn(write_commands(process.stdin, input));
                let idle = self.wait_until_idle();
                tokio::pin!(idle);
                let exit = tokio::select! {
                    _ = self.stop.cancelled() => Exit::Retire,
                    _ = &mut idle => Exit::Retire,
                    _ = &mut reader => Exit::ReadFailed,
                    _ = &mut writer => Exit::WriteFailed,
                    status = process.child.wait() => Exit::Child(status.is_ok()),
                };
                let retiring = matches!(exit, Exit::Retire) || self.stop.is_cancelled();
                if retiring {
                    owner.worker_stopping(self.generation);
                }
                self.stop.cancel();
                let stopped = match exit {
                    Exit::Child(true) => true,
                    _ => {
                        if matches!(exit, Exit::Retire) {
                            let grace = async {
                                self.commands.send(Command::Shutdown).await.ok();
                                process.child.wait().await
                            };
                            if matches!(time::timeout(CONTROL_TIMEOUT, grace).await, Ok(Ok(_))) {
                                true
                            } else {
                                kill_and_reap(&mut process.child).await.is_ok()
                            }
                        } else {
                            kill_and_reap(&mut process.child).await.is_ok()
                        }
                    }
                };
                if !matches!(exit, Exit::ReadFailed) {
                    reader.abort();
                    let _ = reader.await;
                }
                if !matches!(exit, Exit::WriteFailed) {
                    writer.abort();
                    let _ = writer.await;
                }
                stopped
            }
            Err(error) => {
                tracing::warn!(generation = self.generation, %error, "Voice provider failed to start");
                !matches!(error, VoiceProviderError::ReapFailed)
            }
        };
        self.requests().pending.clear();
        owner.worker_exited(self.generation, reaped);
        self.state.send_replace(ProcessState::Exited { reaped });
    }

    async fn wait_until_idle(&self) {
        loop {
            let changed = self.changed.notified();
            let deadline = {
                let requests = self.requests();
                let deadline = requests.last_activity + IDLE_TIMEOUT;
                if requests.pending.is_empty() {
                    if Instant::now() >= deadline {
                        self.stop.cancel();
                        tracing::debug!(
                            generation = self.generation,
                            "Retiring idle voice provider"
                        );
                        return;
                    }
                    Some(deadline)
                } else {
                    None
                }
            };
            match deadline {
                Some(deadline) => tokio::select! {
                    _ = changed => {},
                    _ = time::sleep_until(deadline) => {},
                },
                None => changed.await,
            }
        }
    }

    async fn launch(&self) -> Result<Process, VoiceProviderError> {
        let artifact = check_installation().await?;
        if self.stop.is_cancelled() {
            return Err(VoiceProviderError::Cancelled);
        }
        let mut command = tokio::process::Command::new(&artifact.executable);
        command.env_clear();
        for key in [
            "SystemRoot",
            "HTTP_PROXY",
            "HTTPS_PROXY",
            "ALL_PROXY",
            "NO_PROXY",
            "http_proxy",
            "https_proxy",
            "all_proxy",
            "no_proxy",
        ] {
            if let Some(value) = std::env::var_os(key) {
                command.env(key, value);
            }
        }
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        #[cfg(windows)]
        let job = ManagedJob::new()?;
        let mut child = command.spawn()?;
        #[cfg(windows)]
        if let Err(error) = child
            .raw_handle()
            .ok_or_else(|| io::Error::other("missing Voice process handle"))
            .and_then(|handle| job.assign(handle))
        {
            kill_and_reap(&mut child).await?;
            return Err(error.into());
        }
        drop(artifact);
        let (Some(mut stdin), Some(mut stdout)) = (child.stdin.take(), child.stdout.take()) else {
            kill_and_reap(&mut child).await?;
            return Err(VoiceProviderError::Unavailable);
        };
        let nonce = uuid::Uuid::new_v4().to_string();
        let handshake = async {
            write_frame(
                &mut stdin,
                &Command::Hello {
                    version: PROTOCOL_VERSION,
                    nonce: nonce.clone(),
                },
            )
            .await?;
            let reply = read_frame::<Reply>(&mut stdout).await?;
            match reply {
                Some(Reply::Hello {
                    version: PROTOCOL_VERSION,
                    nonce: echoed,
                }) if echoed == nonce => Ok(()),
                _ => Err(VoiceProviderError::Protocol),
            }
        };
        let hello = tokio::select! {
            biased;
            _ = self.stop.cancelled() => Err(VoiceProviderError::Cancelled),
            result = time::timeout(CONTROL_TIMEOUT, handshake) => result.unwrap_or(Err(VoiceProviderError::Timeout(CONTROL_TIMEOUT))),
        };
        if let Err(error) = hello {
            kill_and_reap(&mut child).await?;
            return Err(error);
        }
        Ok(Process {
            child,
            stdin,
            stdout,
            #[cfg(windows)]
            _job: job,
        })
    }

    async fn read_replies(self: Arc<Self>, mut stdout: ChildStdout) -> io::Result<()> {
        while let Some(reply) = read_frame::<Reply>(&mut stdout).await? {
            let (generation, id) = match &reply {
                Reply::Started { generation, id, .. }
                | Reply::Event { generation, id, .. }
                | Reply::Result { generation, id, .. }
                | Reply::Error { generation, id, .. } => (*generation, *id),
                Reply::Shutdown if self.stop.is_cancelled() => break,
                _ => return Err(io::ErrorKind::InvalidData.into()),
            };
            if generation != self.generation {
                return Err(io::ErrorKind::InvalidData.into());
            }
            if let Some(sender) = self.requests().pending.get(&id) {
                if matches!(
                    sender.try_send(reply),
                    Err(mpsc::error::TrySendError::Full(_))
                ) {
                    return Err(io::Error::other("voice reply queue is full"));
                }
            }
        }
        Ok(())
    }
}

pub(super) async fn check_installation() -> Result<InstalledTerminalProvider, VoiceProviderError> {
    tokio::task::spawn_blocking(|| {
        let server = std::env::current_exe()?;
        let artifact =
            resolve_voice_provider(&server).map_err(|error| io::Error::other(error.to_string()))?;
        artifact
            .revalidate_single_executable(PROTOCOL_VERSION)
            .map_err(|error| io::Error::other(error.to_string()))?;
        Ok(artifact)
    })
    .await
    .map_err(io::Error::other)?
}

struct Process {
    child: Child,
    stdin: ChildStdin,
    stdout: ChildStdout,
    #[cfg(windows)]
    _job: ManagedJob,
}

enum Exit {
    Retire,
    ReadFailed,
    WriteFailed,
    Child(bool),
}

async fn write_commands(
    mut input: ChildStdin,
    mut commands: mpsc::Receiver<Command>,
) -> io::Result<()> {
    while let Some(command) = commands.recv().await {
        write_frame(&mut input, &command).await?;
    }
    Ok(())
}

async fn kill_and_reap(child: &mut Child) -> Result<(), VoiceProviderError> {
    if child
        .try_wait()
        .map_err(|_| VoiceProviderError::ReapFailed)?
        .is_none()
    {
        let _ = child.start_kill();
        time::timeout(CONTROL_TIMEOUT, child.wait())
            .await
            .map_err(|_| VoiceProviderError::ReapFailed)?
            .map_err(|_| VoiceProviderError::ReapFailed)?;
    }
    Ok(())
}

pub(super) struct Exchange {
    worker: Arc<VoiceWorker>,
    id: u64,
    replies: mpsc::Receiver<Reply>,
    finished: bool,
    _permit: OwnedSemaphorePermit,
}

impl Exchange {
    pub(super) async fn recv(&mut self) -> Result<Reply, VoiceProviderError> {
        let reply = tokio::select! {
            biased;
            _ = self.worker.stop.cancelled() => return Err(VoiceProviderError::Cancelled),
            reply = self.replies.recv() => reply.ok_or(VoiceProviderError::Unavailable)?,
        };
        self.finished = matches!(reply, Reply::Result { .. } | Reply::Error { .. });
        Ok(reply)
    }

    pub(super) async fn audio(&self, audio_b64: String) -> Result<(), VoiceProviderError> {
        self.worker
            .send(Command::Audio {
                generation: self.worker.generation,
                id: self.id,
                audio_b64,
            })
            .await
    }

    pub(super) async fn finish(&self) -> Result<(), VoiceProviderError> {
        self.worker
            .send(Command::Finish {
                generation: self.worker.generation,
                id: self.id,
            })
            .await
    }
}

impl Drop for Exchange {
    fn drop(&mut self) {
        {
            let mut requests = self.worker.requests();
            requests.pending.remove(&self.id);
            requests.last_activity = Instant::now();
        }
        self.worker.changed.notify_one();
        if !self.finished && !self.worker.stop.is_cancelled() {
            let cancel = Command::Cancel {
                generation: self.worker.generation,
                id: self.id,
            };
            if self.worker.commands.try_send(cancel).is_err() {
                self.worker.stop.cancel();
            }
        }
    }
}
