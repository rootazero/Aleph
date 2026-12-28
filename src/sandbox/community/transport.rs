//! One LF-delimited sandbox v1 exchange. Adapter stderr is never a report.
#[cfg(windows)]
pub(super) use super::windows::try_write;
#[cfg(windows)]
use super::windows::{ChildStdin, ChildStdout};
use super::{CommunityError, Manifest};
use crate::sandbox::SandboxOutput;
use aleph_slot_api::sandbox::{
    AdapterFrame, Cleanup, CoreFrame, RejectionReason, Status, Stream, MAX_FRAME_BYTES,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use std::collections::VecDeque;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
#[cfg(not(windows))]
use tokio::{
    io::AsyncWriteExt,
    process::{ChildStdin, ChildStdout},
};

use CommunityError::Protocol;
type Result<T> = std::result::Result<T, CommunityError>;
type Reader = BufReader<ChildStdout>;

pub(super) fn encode(frame: &CoreFrame) -> Result<Vec<u8>> {
    let mut line = serde_json::to_vec(frame).map_err(|_| Protocol)?;
    if line.len() > MAX_FRAME_BYTES {
        return Err(Protocol);
    }
    line.push(b'\n');
    Ok(line)
}

// The caller owns the pipe exclusively. Never wait for capacity under the
// registry lock, even if a future launcher changes the descriptor flags.
#[cfg(unix)]
pub(super) fn try_write(input: &mut ChildStdin, bytes: &[u8]) -> std::io::Result<usize> {
    use std::os::fd::AsRawFd;
    let fd = input.as_raw_fd();
    // SAFETY: input owns fd for both calls, and bytes remains live for write.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 {
        return Err(std::io::Error::last_os_error());
    }
    if flags & libc::O_NONBLOCK == 0 {
        return Err(std::io::ErrorKind::Unsupported.into());
    }
    let count = unsafe { libc::write(fd, bytes.as_ptr().cast(), bytes.len()) };
    if count < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(count as usize)
}

#[cfg(not(any(unix, windows)))]
pub(super) fn try_write(_: &mut ChildStdin, _: &[u8]) -> std::io::Result<usize> {
    Err(std::io::ErrorKind::Unsupported.into())
}

pub(super) async fn send(input: &mut ChildStdin, frame: &CoreFrame) -> Result<()> {
    write_remaining(input, &encode(frame)?).await
}

#[cfg(windows)]
pub(super) async fn write_remaining(input: &mut ChildStdin, bytes: &[u8]) -> Result<()> {
    super::windows::write_remaining(input, bytes)
        .await
        .map_err(|_| Protocol)
}

#[cfg(not(windows))]
pub(super) async fn write_remaining(input: &mut ChildStdin, bytes: &[u8]) -> Result<()> {
    input.write_all(bytes).await.map_err(|_| Protocol)?;
    input.flush().await.map_err(|_| Protocol)
}

async fn receive(output: &mut Reader) -> Result<AdapterFrame> {
    let mut line = Vec::new();
    output
        .take(MAX_FRAME_BYTES as u64 + 1)
        .read_until(b'\n', &mut line)
        .await
        .map_err(|_| Protocol)?;
    if line.pop() != Some(b'\n') {
        return Err(Protocol);
    }
    serde_json::from_slice(&line).map_err(|_| Protocol)
}

pub(super) async fn handshake(
    input: &mut ChildStdin,
    output: &mut Reader,
    manifest: &Manifest,
) -> Result<()> {
    send(
        input,
        &CoreFrame::Hello {
            protocol: manifest.protocol.clone(),
            id: manifest.id.clone(),
        },
    )
    .await?;
    match receive(output).await? {
        AdapterFrame::Ready {
            protocol,
            id,
            modes,
            policy_features,
        } if protocol == manifest.protocol
            && id == manifest.id
            && modes.len() == manifest.modes.len()
            && modes.iter().all(|mode| manifest.modes.contains(mode))
            && policy_features.len() == manifest.policy_features.len()
            && policy_features
                .iter()
                .all(|f| manifest.policy_features.contains(f)) =>
        {
            Ok(())
        }
        _ => Err(Protocol),
    }
}

pub(super) enum Terminal {
    Rejected(RejectionReason),
    Finished(Status, Cleanup),
}

pub(super) async fn collect(
    output: &mut Reader,
    id: &str,
    capture: &mut Capture,
) -> Result<Terminal> {
    let mut started = false;
    loop {
        match receive(output).await? {
            AdapterFrame::Started { execution_id } if !started && execution_id == id => {
                started = true
            }
            AdapterFrame::Rejected {
                execution_id,
                reason,
                ..
            } if !started && execution_id == id => return Ok(Terminal::Rejected(reason)),
            AdapterFrame::Output {
                execution_id,
                stream,
                bytes_base64,
            } if started && execution_id == id => {
                let data = STANDARD.decode(bytes_base64).map_err(|_| Protocol)?;
                let target = match stream {
                    Stream::Stdout => &mut capture.stdout,
                    Stream::Stderr => &mut capture.stderr,
                };
                target.append(&data, capture.limit);
            }
            AdapterFrame::Finished {
                execution_id,
                status,
                cleanup,
                stdout_truncated_bytes,
                stderr_truncated_bytes,
                drain_incomplete,
            } if started && execution_id == id => {
                capture.stdout.reported = stdout_truncated_bytes;
                capture.stderr.reported = stderr_truncated_bytes;
                capture.drain_incomplete = drain_incomplete;
                return Ok(Terminal::Finished(status, cleanup));
            }
            _ => return Err(Protocol),
        }
    }
}

#[derive(Default)]
pub(super) struct Capture {
    limit: usize,
    stdout: Retained,
    stderr: Retained,
    drain_incomplete: bool,
}

impl Capture {
    pub fn new(total: usize) -> Self {
        Self {
            limit: total / 2,
            ..Default::default()
        }
    }
    pub fn finish(self, duration_ms: u64) -> Result<SandboxOutput> {
        let (stdout, stdout_truncated_bytes) = self.stdout.finish(self.limit);
        let (stderr, stderr_truncated_bytes) = self.stderr.finish(self.limit);
        let mut out = SandboxOutput {
            stdout,
            stderr,
            stdout_truncated_bytes,
            stderr_truncated_bytes,
            duration_ms,
            truncated: stdout_truncated_bytes != 0 || stderr_truncated_bytes != 0,
            drain_incomplete: self.drain_incomplete,
            ..Default::default()
        };
        if !crate::sandbox::scrub::scrub_and_gate_output(&mut out).is_empty() {
            return Err(CommunityError::OutputBlocked);
        }
        Ok(out)
    }
}

// Match native capture: 40% head, rolling tail, tiny budgets keep the head.
#[derive(Default)]
struct Retained {
    head: Vec<u8>,
    tail: VecDeque<u8>,
    after_head: Option<u8>,
    dropped: u64,
    reported: u64,
}
impl Retained {
    fn append(&mut self, bytes: &[u8], limit: usize) {
        let head = if limit < 256 {
            limit
        } else {
            limit.saturating_mul(2) / 5
        };
        let take = bytes.len().min(head - self.head.len());
        self.head.extend_from_slice(&bytes[..take]);
        let rest = &bytes[take..];
        if self.after_head.is_none() {
            self.after_head = rest.first().copied();
        }
        let excess = (self.tail.len() + rest.len()).saturating_sub(limit - head);
        self.dropped = self.dropped.saturating_add(excess as u64);
        let drain = excess.min(self.tail.len());
        self.tail.drain(..drain);
        self.tail.extend(&rest[excess - drain..]);
    }
    fn finish(mut self, limit: usize) -> (Vec<u8>, u64) {
        if self.dropped > 0 {
            let mut boundary = self.after_head;
            while boundary.is_some_and(|byte| byte & 0xc0 == 0x80) && !self.head.is_empty() {
                boundary = self.head.pop();
                self.dropped = self.dropped.saturating_add(1);
            }
        }
        if self.dropped > 0 && limit >= 256 {
            while self.tail.front().is_some_and(|b| b & 0xc0 == 0x80) {
                self.tail.pop_front();
                self.dropped = self.dropped.saturating_add(1);
            }
            self.head
                .extend_from_slice(format!("\n…[{} bytes elided]…\n", self.dropped).as_bytes());
        }
        self.head.extend(self.tail);
        (self.head, self.dropped.saturating_add(self.reported))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_scrubs_split_data_and_keeps_native_utf8_cut_points() {
        let mut capture = Capture::new(512);
        capture.stdout.append(b"key=sk-pr", 256);
        capture
            .stdout
            .append(format!("oj-{}", "A".repeat(40)).as_bytes(), 256);
        capture.stderr.append("文本".repeat(100).as_bytes(), 256);
        let out = capture.finish(0).unwrap();
        assert_eq!(out.stdout, b"key=[REDACTED:sk_proj]");
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert!(stderr.starts_with("文本"));
        assert!(stderr.ends_with("文本"));
        assert!(stderr.contains("345 bytes elided"));
        assert_eq!(out.stderr_truncated_bytes, 345);
        let mut tiny = Capture::new(8);
        tiny.stdout.append("文本".as_bytes(), 4);
        let out = tiny.finish(0).unwrap();
        assert_eq!(out.stdout, "文".as_bytes());
        assert_eq!(out.stdout_truncated_bytes, 3);
    }
}
