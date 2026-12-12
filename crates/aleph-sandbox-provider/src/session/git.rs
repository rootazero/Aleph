use std::{
    fs::File,
    io,
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::Duration,
};

use aleph_sandbox_provider_ipc::{
    config::NativeSandboxConfig, git_workspace::WorkspaceIdentity, DialogueFrame, OutputStream,
    SandboxEvent, StreamChunk,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    sync::mpsc,
    time::Instant,
};
use tokio_util::sync::CancellationToken;

use super::{invalid, prepare_terminal, timeout_before_spawn, Output, PendingTerminal};
use crate::sandbox::{
    driver::OsSandboxDriverTrait,
    managed::{ManagedChild, ManagedOutput},
    shell_lifecycle::ShellLifecycle,
    SandboxError, SandboxOutput,
};

const MAX_GIT_RECORD: usize = 64 + b" missing\r\n".len();

pub(super) struct Run {
    pub root: PathBuf,
    pub identity: WorkspaceIdentity,
    pub workspace: io::Result<File>,
    pub object_id_hex_len: u8,
    pub deadline: Instant,
    pub max_output_bytes: usize,
}

struct Record {
    sequence: u64,
    frame: DialogueFrame,
}

pub(super) struct Dialogue {
    next: Arc<AtomicU64>,
    sender: mpsc::Sender<Record>,
}

impl Dialogue {
    pub(super) fn accept(&self, sequence: u64, frame: DialogueFrame) {
        if sequence != 0
            && self
                .next
                .compare_exchange(sequence, 0, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
        {
            // A granted sequence reserves the single slot until the writer
            // resolves that frame. A closed channel retires the grant.
            let _ = self.sender.try_send(Record { sequence, frame });
        }
    }
}

pub(super) struct Input {
    next: Arc<AtomicU64>,
    receiver: mpsc::Receiver<Record>,
}

pub(super) fn dialogue() -> (Dialogue, Input) {
    let next = Arc::new(AtomicU64::new(0));
    let (sender, receiver) = mpsc::channel(1);
    (
        Dialogue {
            next: next.clone(),
            sender,
        },
        Input { next, receiver },
    )
}

pub(super) async fn execute(
    driver: &dyn OsSandboxDriverTrait,
    config: &NativeSandboxConfig,
    run: Run,
    input: Input,
    output: &Output,
    control: &ShellLifecycle,
) -> io::Result<Option<PendingTerminal>> {
    let result = async {
        driver.execution_preflight()?;
        if !driver.git_object_type_preflight() {
            return Err(SandboxError::UnsupportedPolicy {
                platform: driver.platform(),
                feature: "git_object_type".into(),
                reason: "fixed Git isolation prerequisites are unavailable".into(),
            });
        }
        let workspace = run.workspace.map_err(workspace_error)?;
        if !matches!(run.object_id_hex_len, 40 | 64) || !run.root.is_absolute() {
            return Err(workspace_error("invalid Git workspace or object ID format"));
        }
        // Hold the identity through reaping. Launchers use this file directly
        // or lock the path it denotes before allowing the service to run.
        run.identity
            .verify(&workspace, &run.root)
            .map_err(workspace_error)?;
        #[cfg(not(target_os = "macos"))]
        super::check_protected_read_paths(
            std::iter::once(run.root.as_path()),
            config,
            driver.platform(),
        )?;
        #[cfg(target_os = "macos")]
        let _ = config;
        let child = driver.spawn_git_object_type(&run.root, &workspace, control)?;
        supervise(
            child,
            input,
            output,
            control,
            run.deadline,
            usize::from(run.object_id_hex_len),
            run.max_output_bytes,
        )
        .await
    }
    .await;
    if !control.settled() {
        return Err(io::Error::other("Git sandbox job cleanup is unconfirmed"));
    }
    prepare_terminal(result, output, control, false).await
}

fn workspace_error(error: impl std::fmt::Display) -> SandboxError {
    SandboxError::CapabilityDenied {
        reason: format!("fixed Git workspace refused: {error}"),
    }
}

async fn supervise(
    mut child: ManagedChild,
    mut input: Input,
    output: &Output,
    control: &ShellLifecycle,
    deadline: Instant,
    oid_len: usize,
    max_output_bytes: usize,
) -> Result<SandboxOutput, SandboxError> {
    let start = Instant::now();
    let pipes = child.process.take_stdio();
    input.next.store(1, Ordering::Release);
    control.ready().await;

    let exited = CancellationToken::new();
    let expire = || tokio::time::sleep_until(deadline);
    let wait = async {
        let result = tokio::select! {
            biased;
            _ = control.cancelled() => None,
            _ = expire() => None,
            result = child.process.wait() => Some(result),
        };
        let result = match result {
            Some(result) => result,
            None => {
                let _ = child.process.start_kill();
                tokio::time::timeout(Duration::from_secs(2), child.process.wait())
                    .await
                    .map_err(io::Error::other)?
            }
        };
        exited.cancel();
        if result.is_ok() {
            control.reaped(control.cancellation_requested());
        }
        result
    };
    let feed = async {
        let result = tokio::select! {
            biased;
            _ = control.cancelled() => Ok(()),
            _ = expire() => Ok(()),
            result = write_input(&mut input, pipes.stdin, output, oid_len) => result,
            _ = exited.cancelled() => Ok(()),
        };
        input.next.store(0, Ordering::Release);
        if result.is_err() {
            control.request_cancel();
        }
        result
    };
    let drain = async {
        // Git errors can contain repository paths or configuration text.
        // The fixed operation only emits bounded, normalized type records.
        let stderr = async {
            if let Some(mut stderr) = pipes.stderr {
                tokio::io::copy(&mut stderr, &mut tokio::io::sink()).await?;
            }
            Ok::<_, io::Error>(())
        };
        tokio::select! {
            biased;
            _ = control.cancelled() => Ok(()),
            _ = expire() => Err(io::Error::new(io::ErrorKind::TimedOut, "Git output timed out")),
            result = async { tokio::try_join!(read_output(pipes.stdout, output, oid_len, max_output_bytes), stderr).map(|_| ()) } => {
                if result.is_err() { control.request_cancel(); }
                result
            },
        }
    };
    let (exit, input, drain) = tokio::join!(wait, feed, drain);
    let exit = exit.map_err(|e| SandboxError::ExecutionFailed(e.to_string()))?;
    if Instant::now() >= deadline && !control.cancellation_requested() {
        return Err(timeout_before_spawn(start.elapsed()));
    }
    input
        .and(drain)
        .map_err(|e| SandboxError::Io(e.to_string()))?;
    Ok(SandboxOutput {
        exit_code: exit.code,
        ..Default::default()
    })
}

async fn write_input(
    input: &mut Input,
    writer: Option<impl AsyncWrite + Unpin>,
    output: &Output,
    oid_len: usize,
) -> io::Result<()> {
    let mut writer =
        writer.ok_or_else(|| invalid("Git child did not provide a private stdin pipe"))?;
    while let Some(Record { sequence, frame }) = input.receiver.recv().await {
        match frame {
            DialogueFrame::Data { chunk } => {
                write_record(&mut writer, &chunk.into_bytes(), oid_len).await?;
                let next = sequence
                    .checked_add(1)
                    .ok_or_else(|| invalid("Git input sequence exhausted"))?;
                acknowledge(output, sequence, Some((&input.next, next))).await?;
            }
            DialogueFrame::Eof => {
                drop(writer);
                return acknowledge(output, sequence, None).await;
            }
        }
    }
    Ok(())
}

async fn acknowledge(
    output: &Output,
    sequence: u64,
    next: Option<(&AtomicU64, u64)>,
) -> io::Result<()> {
    let receipt = output
        .out
        .control
        .reserve()
        .await
        .map_err(io::Error::other)?;
    if let Some((gate, sequence)) = next {
        gate.store(sequence, Ordering::Release);
    }
    receipt.send(SandboxEvent::DialogueInputWritten {
        id: output.id,
        sequence,
    });
    Ok(())
}

fn valid_oid(oid: &[u8], oid_len: usize) -> bool {
    oid.len() == oid_len && oid.iter().all(u8::is_ascii_hexdigit)
}

async fn write_record(
    mut writer: impl AsyncWrite + Unpin,
    bytes: &[u8],
    oid_len: usize,
) -> io::Result<()> {
    if !bytes
        .strip_suffix(b"\n")
        .is_some_and(|oid| valid_oid(oid, oid_len))
    {
        return Err(invalid(
            "Git stdin requires exactly one full hexadecimal object ID",
        ));
    }
    if writer.write(bytes).await? != bytes.len() {
        return Err(io::Error::new(
            io::ErrorKind::WriteZero,
            "partial Git input write retired the pipe",
        ));
    }
    // The Windows file adapter completes its background pipe write at flush.
    writer.flush().await
}

fn normalize_output(bytes: &[u8], oid_len: usize) -> io::Result<&'static [u8]> {
    let line = bytes
        .strip_suffix(b"\r\n")
        .or_else(|| bytes.strip_suffix(b"\n"))
        .ok_or_else(|| invalid("Git object type record has no line ending"))?;
    match line {
        b"commit" => Ok(b"commit\n"),
        b"tree" => Ok(b"tree\n"),
        b"blob" => Ok(b"blob\n"),
        b"tag" => Ok(b"tag\n"),
        _ if line
            .strip_suffix(b" missing")
            .is_some_and(|oid| valid_oid(oid, oid_len)) =>
        {
            Ok(b"missing\n")
        }
        _ => Err(invalid("Git returned an invalid object type record")),
    }
}

async fn read_output(
    reader: Option<ManagedOutput>,
    output: &Output,
    oid_len: usize,
    mut remaining: usize,
) -> io::Result<()> {
    let mut reader = BufReader::new(reader.ok_or_else(|| invalid("Git child has no stdout"))?);
    let mut record = Vec::with_capacity(MAX_GIT_RECORD);
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            return if record.is_empty() {
                Ok(())
            } else {
                Err(invalid("Git output ended within a record"))
            };
        }
        let delimiter = available.iter().position(|&byte| byte == b'\n');
        let count = delimiter.map_or(available.len(), |index| index + 1);
        if record.len() + count > MAX_GIT_RECORD {
            return Err(invalid("Git object type record is too long"));
        }
        record.extend_from_slice(&available[..count]);
        reader.consume(count);
        if delimiter.is_some() {
            let normalized = normalize_output(&record, oid_len)?;
            remaining = remaining
                .checked_sub(normalized.len())
                .ok_or_else(|| invalid("Git object type output budget exhausted"))?;
            output
                .bytes(
                    OutputStream::Stdout,
                    StreamChunk::new(normalized.to_vec())?,
                    false,
                )
                .await?;
            record.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncReadExt;

    #[test]
    fn git_output_normalizes_crlf_and_sha256_missing() {
        assert_eq!(normalize_output(b"tag\r\n", 64).unwrap(), b"tag\n");
        let missing = format!("{} missing\r\n", "a".repeat(64));
        assert_eq!(
            normalize_output(missing.as_bytes(), 64).unwrap(),
            b"missing\n"
        );
        assert!(normalize_output(missing.as_bytes(), 40).is_err());
        assert!(normalize_output(b"tag", 64).is_err());
    }

    #[tokio::test]
    async fn short_git_pipe_write_retires_the_record_without_retry() {
        let (writer, mut reader) = tokio::io::duplex(3);
        let bytes = format!("{}\n", "a".repeat(40));
        let result = write_record(writer, bytes.as_bytes(), 40).await;
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::WriteZero);
        let mut written = Vec::new();
        reader.read_to_end(&mut written).await.unwrap();
        assert_eq!(written, b"aaa");
    }

    #[tokio::test]
    async fn git_pipe_never_receives_invalid_or_multiple_records() {
        for bytes in [
            b"abcd\n".to_vec(),
            format!("{}\n\n", "a".repeat(40)).into_bytes(),
        ] {
            let (writer, mut reader) = tokio::io::duplex(128);
            let result = write_record(writer, &bytes, 40).await;
            assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidData);
            let mut written = Vec::new();
            reader.read_to_end(&mut written).await.unwrap();
            assert!(written.is_empty());
        }
    }
}
