use super::{
    domain::{DelegationError as Error, Result, Snapshot},
    identity::Permit,
    registration::Registration,
    runtime::{Boundary, Exclusive, Settings},
    store::{retry_busy, Store},
    transition::{Attempt, AttemptState, Change, SendResult, Settlement},
};
use aleph_protocol::pr_delegation::{AttemptId, DelegationId, Delivery};
use serde::Deserialize;
use serde_json::json;
use std::{
    io::Write,
    process::{Child, ChildStdin, Command, Stdio},
    sync::{Arc, Mutex},
};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    sync::watch,
    task::JoinHandle,
};
use uuid::Uuid;

// The isolated Linux receiver gets a single atomic write, including its line terminator.
const MAX_LINE: usize = 4096;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply {
    delegation_id: DelegationId,
    attempt_id: AttemptId,
    instance: String,
    location: String,
    result: Receipt,
}

#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub(super) enum Receipt {
    Accepted,
    Rejected,
}

struct Process(Child);

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub(super) struct Receiver {
    store: Store,
    instance: String,
    pipe: Uuid,
    settings: Settings,
    process: Mutex<Option<Process>>,
    writer: Mutex<ChildStdin>,
    settled: watch::Receiver<Result<()>>,
    reader: JoinHandle<Result<()>>,
}

impl Drop for Receiver {
    fn drop(&mut self) {
        self.reader.abort();
    }
}

impl Receiver {
    pub(super) fn start(
        registration: &Registration,
        owner: Arc<Exclusive>,
        settings: Settings,
    ) -> Result<Self> {
        registration.check_files()?;
        registration.check(&*registration.store.connect()?)?;
        let manifest = &registration.manifest;
        let mut command = Command::new(&manifest.receiver);
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::process::CommandExt;
            let parent = std::process::id();
            // SAFETY: only async-signal-safe operations between fork and exec. The parent
            // check also closes the window where it died before the signal was installed.
            unsafe {
                command.pre_exec(move || {
                    if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    if libc::getppid() as u32 != parent {
                        return Err(std::io::Error::from_raw_os_error(libc::ECHILD));
                    }
                    Ok(())
                });
            }
        }
        let mut child = Process(
            command
                .env_clear()
                .current_dir(&manifest.root)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|_| Error::Unavailable)?,
        );
        let writer = child.0.stdin.take().ok_or(Error::Unavailable)?;
        nonblocking(&writer)?;
        let stdout =
            tokio::process::ChildStdout::from_std(child.0.stdout.take().ok_or(Error::Unavailable)?)
                .map_err(|_| Error::Unavailable)?;
        let pipe = Uuid::new_v4();
        let (signal, settled) = watch::channel(Ok(()));
        let reader_settings = settings.clone();
        let reader = tokio::spawn(async move {
            let result = read_receipts(stdout, &owner, pipe, reader_settings, signal).await;
            if let Err(error) = &result {
                owner.fail(error);
            }
            result
        });
        Ok(Self {
            store: registration.store.clone(),
            instance: manifest.destination_instance.to_string(),
            pipe,
            settings,
            process: Mutex::new(Some(child)),
            writer: Mutex::new(writer),
            settled,
            reader,
        })
    }

    pub(super) fn available(&self) -> Result<()> {
        self.settled.borrow().clone()?;
        if self.reader.is_finished() {
            return Err(Error::Unavailable);
        }
        let mut process = self.process.lock().map_err(|_| Error::Unavailable)?;
        if process
            .as_mut()
            .ok_or(Error::Unavailable)?
            .0
            .try_wait()
            .map_err(|_| Error::Unavailable)?
            .is_some()
        {
            return Err(Error::Unavailable);
        }
        Ok(())
    }

    pub(super) async fn submit(
        &self,
        attempt: &Attempt,
        permit: Permit,
        snapshot: &Snapshot,
    ) -> Result<Receipt> {
        let row = self.store.get(&attempt.delegation_id)?;
        let draft = row.grant.draft();
        let obs = row
            .progress
            .observation
            .as_ref()
            .ok_or(Error::InvalidSnapshot)?;
        if row.latest.as_ref() != Some(attempt)
            || attempt.target != self.instance
            || row.binding.record().destination_instance != self.instance
            || !snapshot.matches(&row.grant)
            || obs.head != snapshot.head()
            || obs.run != snapshot.run()
            || &obs.check != snapshot.check()
        {
            return Err(Error::ScopeMismatch);
        }
        let mut frame = serde_json::to_vec(&json!({
            "delegation_id":row.id,"attempt_id":attempt.id,"instance":self.instance,"location":draft.destination,
            "facts":{"repository":draft.repository,"pr":draft.pr,"head":obs.head,"run":obs.run,
                     "status":"failed","failed_step":draft.step,"observed_at":obs.observed_at}
        }))?;
        frame.push(b'\n');
        if frame.len() > MAX_LINE {
            return Err(Error::InvalidTarget);
        }
        let mut settled = self.settled.clone();
        let written = permit
            .for_pipe(self.pipe)
            .dispatch(
                attempt,
                || self.settings.now(),
                |_, _| {
                    // No channel or async writer is allowed between the last authorization and write(2).
                    self.writer
                        .lock()
                        .ok()
                        .and_then(|mut writer| writer.write(&frame).ok())
                },
            )
            .await?;
        if written != Some(frame.len()) {
            if written.unwrap_or_default() == 0 {
                retry_busy(|| {
                    self.store.apply(
                        Change::Settle {
                            id: row.id.clone(),
                            attempt: attempt.id.clone(),
                            result: Settlement::TransferRefused,
                        },
                        self.settings.now(),
                    )
                })
                .await?;
            }
            return Err(Error::Unavailable);
        }
        loop {
            match self.store.get(&row.id)?.delivery() {
                Delivery::Delivered => return Ok(Receipt::Accepted),
                Delivery::Rejected => return Ok(Receipt::Rejected),
                Delivery::Sending => settled.changed().await.map_err(|_| Error::Unavailable)?,
                _ => return Err(Error::Unavailable),
            }
        }
    }

    pub(super) async fn stop(&mut self) -> Result<()> {
        self.reader.abort();
        let result = (&mut self.reader).await;
        self.process
            .get_mut()
            .map_err(|_| Error::Unavailable)?
            .take();
        match result {
            Ok(res) => res,
            Err(e) if e.is_cancelled() => Ok(()),
            _ => Err(Error::Unavailable),
        }
    }
}

#[cfg(target_os = "linux")]
fn nonblocking(writer: &ChildStdin) -> Result<()> {
    use std::os::fd::AsRawFd;
    // SAFETY: the exclusively owned stdin descriptor remains open for this call.
    if unsafe { libc::fcntl(writer.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) } == -1 {
        return Err(Error::Unavailable);
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn nonblocking(_: &ChildStdin) -> Result<()> {
    Err(Error::Unavailable)
}

async fn read_receipts(
    stdout: tokio::process::ChildStdout,
    owner: &Exclusive,
    pipe: Uuid,
    settings: Settings,
    signal: watch::Sender<Result<()>>,
) -> Result<()> {
    let mut input = BufReader::new(stdout);
    let mut line = Vec::new();
    loop {
        let Ok(bytes) = input.fill_buf().await else {
            return Ok(());
        };
        if bytes.is_empty() {
            return Ok(());
        }
        let end = bytes.iter().position(|&b| b == b'\n');
        let n = end.map_or(bytes.len(), |pos| pos + 1);
        if line.len() + n > MAX_LINE {
            let _ = signal.send_replace(Err(Error::InvalidSnapshot));
            return Ok(());
        }
        line.extend_from_slice(&bytes[..n]);
        input.consume(n);
        if end.is_none() {
            continue;
        }
        let reply = serde_json::from_slice::<Reply>(&line);
        line.clear();
        let Ok(reply) = reply else { continue };
        let row = match retry_busy(|| owner.store.get(&reply.delegation_id)).await {
            Ok(row) => row,
            Err(Error::NotFound | Error::InvalidRow) => continue,
            Err(e) => return Err(e),
        };
        let Some(attempt) = row.latest else { continue };
        if attempt.pipe != Some(pipe)
            || attempt.id != reply.attempt_id
            || attempt.target != reply.instance
            || row.grant.draft().destination != reply.location
            || !matches!(
                attempt.state,
                AttemptState::Dispatched | AttemptState::Send(_)
            )
        {
            continue;
        }
        settings
            .reach(Boundary::BeforeReceipt, &reply.delegation_id)
            .await;
        let result = match reply.result {
            Receipt::Accepted => SendResult::Delivered,
            Receipt::Rejected => SendResult::Rejected,
        };
        let settled = retry_busy(|| {
            owner.store.apply(
                Change::Settle {
                    id: reply.delegation_id.clone(),
                    attempt: reply.attempt_id.clone(),
                    result: Settlement::Send(result),
                },
                settings.now(),
            )
        })
        .await;
        if !matches!(settled, Err(Error::InvalidRow)) {
            settled?;
        }
        let _ = signal.send_replace(Ok(()));
    }
}
