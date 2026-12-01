use std::sync::Arc;

use aleph_sandbox_provider_ipc::{ExecutionId, OutputStream, SandboxEvent, StreamChunk};
use tokio::sync::mpsc;

pub use aleph_sandbox_provider_ipc::OutputStream as LiveStream;

tokio::task_local! {
    pub static LIVE_TAIL: Arc<LiveTail>;
}

pub fn current_live_tail() -> Option<Arc<LiveTail>> {
    LIVE_TAIL.try_with(Arc::clone).ok()
}

pub struct LiveTail {
    pid: std::sync::atomic::AtomicU32,
    report_pid: Option<(ExecutionId, mpsc::Sender<SandboxEvent>)>,
    senders: Option<[mpsc::Sender<StreamChunk>; 2]>,
    #[cfg(test)]
    captured: std::sync::Mutex<Snapshot>,
}

impl LiveTail {
    pub fn reporter(
        senders: [mpsc::Sender<StreamChunk>; 2],
        id: ExecutionId,
        control: mpsc::Sender<SandboxEvent>,
    ) -> Self {
        Self {
            pid: Default::default(),
            report_pid: Some((id, control)),
            senders: Some(senders),
            #[cfg(test)]
            captured: Default::default(),
        }
    }

    pub async fn set_child_pid(&self, pid: u32) {
        self.pid.store(pid, std::sync::atomic::Ordering::Release);
        if let Some((id, control)) = &self.report_pid {
            let _ = control.send(SandboxEvent::LivePid { id: *id, pid }).await;
        }
    }

    #[cfg(test)]
    pub fn child_pid(&self) -> Option<u32> {
        let pid = self.pid.load(std::sync::atomic::Ordering::Acquire);
        (pid != 0).then_some(pid)
    }

    pub async fn push(&self, stream: OutputStream, bytes: &[u8]) {
        if let Some(senders) = &self.senders {
            let sender = &senders[usize::from(stream == OutputStream::Stderr)];
            let chunk =
                StreamChunk::new(bytes.to_vec()).expect("native drain chunk fits IPC limit");
            let _ = sender.send(chunk).await;
        }
        #[cfg(test)]
        {
            let mut snapshot = self.captured.lock().unwrap();
            match stream {
                OutputStream::Stdout => {
                    snapshot.stdout_total += bytes.len() as u64;
                    snapshot.stdout.extend_from_slice(bytes);
                }
                OutputStream::Stderr => {
                    snapshot.stderr_total += bytes.len() as u64;
                    snapshot.stderr.extend_from_slice(bytes);
                }
            }
        }
    }

    #[cfg(test)]
    pub fn new() -> Self {
        Self {
            pid: Default::default(),
            report_pid: None,
            senders: None,
            captured: Default::default(),
        }
    }

    #[cfg(test)]
    pub fn snapshot(&self) -> Snapshot {
        self.captured.lock().unwrap().clone()
    }
}

#[cfg(test)]
#[derive(Clone, Default)]
pub struct Snapshot {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub stdout_total: u64,
    pub stderr_total: u64,
}

#[cfg(test)]
impl Snapshot {
    pub fn is_empty(&self) -> bool {
        self.stdout_total == 0 && self.stderr_total == 0
    }
}
