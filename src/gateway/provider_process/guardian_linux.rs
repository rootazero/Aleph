//! Linux MCP stdio guardian receipts survive forced retirement of the Provider group.

use std::{
    collections::HashSet,
    io,
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
};

use tokio::{
    io::AsyncReadExt,
    net::unix::pipe::Receiver,
    process::Command,
    sync::watch,
    task::JoinHandle,
    time::{timeout_at, Instant},
};

const RECEIPT_FD_ENV: &str = "ALEPH_MCP_GUARDIAN_FD";
pub(super) const ROLE: &[u8] = b"ALEPH_MCP_PROVIDER_GUARDIAN=1";

/// Owns the decoder for one exact child. The watcher drains records during the
/// entire lifetime, so several concurrent stdio connections cannot fill the pipe.
pub(super) struct GuardianReceipts {
    ready: watch::Receiver<bool>,
    decoder: Option<JoinHandle<io::Result<()>>>,
    failure: Option<String>,
}

impl GuardianReceipts {
    pub(super) fn attach(command: &mut Command) -> io::Result<Receiver> {
        let mut fds = [-1; 2];
        if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } == -1 {
            return Err(io::Error::last_os_error());
        }
        // pipe2 returned two new descriptors which this function now owns.
        let input = unsafe { OwnedFd::from_raw_fd(fds[0]) };
        let output = unsafe { OwnedFd::from_raw_fd(fds[1]) };
        let input = Receiver::from_owned_fd(input)?;
        command.env(RECEIPT_FD_ENV, output.as_raw_fd().to_string());
        // Only the trusted Provider inherits the writer. The command retains
        // the parent copy until the Command itself is dropped after spawn.
        unsafe {
            command.pre_exec(move || {
                if libc::fcntl(output.as_raw_fd(), libc::F_SETFD, 0) == -1 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        Ok(input)
    }

    pub(super) fn start(input: Receiver, leader: u32) -> Self {
        let (sender, ready) = watch::channel(false);
        let decoder = tokio::spawn(decode(input, leader, sender));
        Self {
            ready,
            decoder: Some(decoder),
            failure: None,
        }
    }

    pub(super) async fn wait_ready(&mut self, deadline: Instant) -> io::Result<()> {
        timeout_at(deadline, self.ready.wait_for(|ready| *ready))
            .await
            .map_err(|_| io::Error::other("MCP guardian handshake timed out"))?
            .map_err(|_| io::Error::other("MCP guardian handshake is missing"))?;
        Ok(())
    }

    pub(super) fn failed_permanently(&self) -> bool {
        self.failure.is_some()
    }

    pub(super) async fn settle(&mut self, deadline: Instant) -> io::Result<()> {
        if let Some(decoder) = self.decoder.as_mut() {
            let result = timeout_at(deadline, decoder)
                .await
                .map_err(|_| io::Error::other("MCP guardian cleanup is unconfirmed"))?;
            self.decoder = None;
            self.failure = result
                .map_err(io::Error::other)
                .and_then(|result| result)
                .err()
                .map(|error| error.to_string());
        }
        match &self.failure {
            Some(error) => Err(io::Error::other(error.clone())),
            None => Ok(()),
        }
    }
}

impl Drop for GuardianReceipts {
    fn drop(&mut self) {
        if let Some(decoder) = self.decoder.take() {
            decoder.abort();
        }
    }
}

async fn decode(mut input: Receiver, leader: u32, ready: watch::Sender<bool>) -> io::Result<()> {
    let mut guardians = HashSet::new();
    let mut record = [0_u8; 5];
    loop {
        // A zero-length read at a record boundary proves that all writers
        // closed. EOF before tag 0 is valid when startup was interrupted.
        if input.read(&mut record[..1]).await? == 0 {
            return if guardians.is_empty() {
                Ok(())
            } else {
                Err(io::Error::other(
                    "MCP guardian exited without confirming cleanup",
                ))
            };
        }
        input.read_exact(&mut record[1..]).await?;
        let pid = u32::from_le_bytes([record[1], record[2], record[3], record[4]]);
        let valid = match record[0] {
            0 if pid == leader && !*ready.borrow() => {
                ready.send_replace(true);
                true
            }
            1 if *ready.borrow() && pid != 0 && pid != leader => guardians.insert(pid),
            2 if *ready.borrow() => guardians.remove(&pid),
            _ => false,
        };
        if !valid {
            return Err(io::Error::other("invalid MCP guardian receipt"));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::{io::AsyncWriteExt, net::unix::pipe};

    use super::*;

    #[tokio::test]
    async fn settle_requires_eof_after_every_guardian_confirms_cleanup() {
        let (mut writer, reader) = pipe::pipe().unwrap();
        let mut receipts = GuardianReceipts::start(reader, 3);
        let deadline = Instant::now() + Duration::from_secs(1);
        writer
            .write_all(&[0, 3, 0, 0, 0, 1, 4, 0, 0, 0])
            .await
            .unwrap();
        receipts.wait_ready(deadline).await.unwrap();
        writer.write_all(&[2, 4, 0, 0, 0]).await.unwrap();
        drop(writer);
        receipts.settle(deadline).await.unwrap();
    }

    #[tokio::test]
    async fn an_unconfirmed_guardian_cannot_be_reported_as_stopped() {
        let (mut writer, reader) = pipe::pipe().unwrap();
        let mut receipts = GuardianReceipts::start(reader, 3);
        let deadline = Instant::now() + Duration::from_secs(1);
        writer
            .write_all(&[0, 3, 0, 0, 0, 1, 4, 0, 0, 0])
            .await
            .unwrap();
        receipts.wait_ready(deadline).await.unwrap();
        drop(writer);
        assert!(receipts.settle(deadline).await.is_err());
        assert!(receipts.settle(deadline).await.is_err());
    }
}
