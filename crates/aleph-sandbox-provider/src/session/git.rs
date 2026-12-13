use std::{fs::File, io, path::PathBuf, time::Duration};

use aleph_sandbox_provider_ipc::{
    config::NativeSandboxConfig,
    git_workspace::{open_git_directory, WorkspaceIdentity},
    OutputStream, StreamChunk,
};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    time::Instant,
};

use super::{invalid, prepare_terminal, Output, PendingTerminal};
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
    pub repository: WorkspaceIdentity,
    pub workspace: io::Result<File>,
    pub stdin: io::Result<File>,
    pub object_id_hex_len: u8,
    pub deadline: Instant,
    pub max_output_bytes: usize,
}

pub(super) async fn execute(
    driver: &dyn OsSandboxDriverTrait,
    config: &NativeSandboxConfig,
    run: Run,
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
        run.identity
            .verify(&workspace, &run.root)
            .map_err(workspace_error)?;
        let repository_error = |err| SandboxError::CapabilityDenied {
            reason: format!("fixed Git directory refused: {err}"),
        };
        let repository = open_git_directory(&workspace).map_err(repository_error)?;
        run.repository
            .verify(&repository, &run.root.join(".git"))
            .map_err(repository_error)?;
        #[cfg(not(target_os = "macos"))]
        super::check_protected_read_paths(
            std::iter::once(run.root.as_path()),
            config,
            driver.platform(),
        )?;
        #[cfg(target_os = "macos")]
        let _ = config;
        let stdin = run.stdin.map_err(workspace_error)?;
        let child = driver.spawn_git_object_type(&run.root, &repository, stdin, control)?;
        supervise(
            child,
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
        let reason = match result {
            Err(error) => format!("Git sandbox job cleanup is unconfirmed: {error}"),
            Ok(_) => "Git sandbox job cleanup is unconfirmed".into(),
        };
        return Err(io::Error::other(reason));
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
    output: &Output,
    control: &ShellLifecycle,
    deadline: Instant,
    oid_len: usize,
    max_output_bytes: usize,
) -> Result<SandboxOutput, SandboxError> {
    let start = Instant::now();
    let pipes = child.process.take_stdio();
    control.ready().await;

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
                let kill = child.process.start_kill();
                match tokio::time::timeout(Duration::from_secs(2), child.process.wait()).await {
                    Ok(result) => result,
                    Err(error) => {
                        let operation = match kill {
                            Ok(()) => "wait after Git job termination".into(),
                            Err(kill_error) => {
                                format!("wait after Git job termination failed ({kill_error})")
                            }
                        };
                        Err(io::Error::other(format!("{operation}: {error}")))
                    }
                }
            }
        };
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
            _ = control.cancelled() => None,
            _ = expire() => None,
            result = async { tokio::try_join!(read_output(pipes.stdout, output, oid_len, max_output_bytes), stderr).map(|_| ()) } => {
                if result.is_err() { control.request_cancel(); }
                Some(result)
            },
        }
    };
    let (exit, drain) = tokio::join!(wait, drain);
    let exit = exit.map_err(|e| SandboxError::ExecutionFailed(e.to_string()))?;
    // The process can exit while a pipe or output credit is still pending.
    let cancelled = control.cancellation_requested();
    control.reaped(cancelled);
    if Instant::now() >= deadline && !cancelled {
        return Err(SandboxError::Timeout {
            elapsed_ms: start.elapsed().as_millis().try_into().unwrap_or(u64::MAX),
            partial_stdout: Vec::new(),
            partial_stderr: Vec::new(),
            drain_incomplete: drain.is_none(),
        });
    }
    let drain_incomplete = drain.is_none();
    if let Some(drain) = drain {
        drain.map_err(|e| SandboxError::Io(e.to_string()))?;
    }
    Ok(SandboxOutput {
        exit_code: exit.code,
        drain_incomplete,
        ..Default::default()
    })
}

fn valid_oid(oid: &[u8], oid_len: usize) -> bool {
    oid.len() == oid_len && oid.iter().all(u8::is_ascii_hexdigit)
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
    use crate::sandbox::managed::{ManagedExit, ManagedProcess, ManagedStdio};
    use aleph_sandbox_provider_ipc::{
        queue::outbound, read_frame, Completion, ExecutionId, SandboxEvent,
    };
    use tokio::io::{AsyncWriteExt, DuplexStream};
    use tokio_util::sync::CancellationToken;

    struct FinishedGit {
        pipes: ManagedStdio,
        exit: io::Result<ManagedExit>,
    }

    #[async_trait::async_trait]
    impl ManagedProcess for FinishedGit {
        fn service_pid(&self) -> u32 {
            1
        }

        fn take_stdio(&mut self) -> ManagedStdio {
            std::mem::take(&mut self.pipes)
        }

        fn start_kill(&mut self) -> io::Result<()> {
            panic!("the child has already returned from wait")
        }

        async fn wait(&mut self) -> io::Result<ManagedExit> {
            std::mem::replace(&mut self.exit, Err(io::Error::other("duplicate wait")))
        }
    }

    async fn finished_git(
        exit: io::Result<ManagedExit>,
    ) -> (ManagedChild, DuplexStream, Output, DuplexStream) {
        let (stdout, mut records) = tokio::io::duplex(64);
        records.write_all(b"blob\r\n").await.unwrap();
        drop(records);
        let (stderr, stderr_writer) = tokio::io::duplex(64);
        let child = ManagedChild {
            process: Box::new(FinishedGit {
                pipes: ManagedStdio {
                    stdin: None,
                    stdout: Some(Box::new(stdout)),
                    stderr: Some(Box::new(stderr)),
                },
                exit,
            }),
            keepalive: None,
        };
        let (out, frames) = outbound();
        let (writer, reader) = tokio::io::duplex(1024);
        tokio::spawn(frames.write_to(writer));
        let id = ExecutionId {
            generation: 1,
            sequence: 1,
        };
        (
            child,
            stderr_writer,
            Output::new(id, out, CancellationToken::new()),
            reader,
        )
    }

    async fn read_blob(reader: &mut DuplexStream, id: ExecutionId) {
        let Some(SandboxEvent::Output {
            id: actual,
            stream: OutputStream::Stdout,
            chunk,
        }) = read_frame(reader).await.unwrap()
        else {
            panic!("missing normalized stdout");
        };
        assert_eq!(actual, id);
        assert_eq!(chunk.into_bytes(), b"blob\n");
    }

    async fn publish_terminal(
        result: Result<SandboxOutput, SandboxError>,
        output: Output,
        control: &ShellLifecycle,
        reader: &mut DuplexStream,
    ) -> Completion {
        let (send, terminal) = prepare_terminal(result, &output, control, false)
            .await
            .unwrap()
            .unwrap();
        send.send(terminal);
        let id = output.id;
        drop(output);
        let mut eof = [false; 2];
        for _ in 0..2 {
            match read_frame(reader).await.unwrap() {
                Some(SandboxEvent::OutputEof { id: actual, stream }) if actual == id => {
                    let index = usize::from(stream == OutputStream::Stderr);
                    assert!(!eof[index], "duplicate EOF for {stream:?}");
                    eof[index] = true;
                }
                event => panic!("expected EOF before Finished, got {event:?}"),
            }
        }
        let Some(SandboxEvent::Finished {
            id: actual,
            completion,
        }) = read_frame(reader).await.unwrap()
        else {
            panic!("missing terminal receipt");
        };
        assert_eq!(actual, id);
        assert!(read_frame::<_, SandboxEvent>(reader)
            .await
            .unwrap()
            .is_none());
        completion
    }

    #[tokio::test]
    async fn git_terminal_follows_both_drains_and_preserves_the_exit_code() {
        let (child, mut stderr, output, mut reader) =
            finished_git(Ok(ManagedExit { code: Some(17) })).await;
        let control = ShellLifecycle::default();
        control.spawn(|| Ok(())).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        let result = {
            let run = supervise(child, &output, &control, deadline, 40, 128);
            tokio::pin!(run);
            tokio::select! {
                biased;
                result = &mut run => panic!("Git completed with stderr still open: {result:?}"),
                _ = read_blob(&mut reader, output.id) => {},
            }
            stderr.write_all(b"private error text").await.unwrap();
            drop(stderr);
            run.await
        };
        let completion = publish_terminal(result, output, &control, &mut reader).await;
        assert_eq!(completion.exit_code, Some(17));
        assert!(completion.spawned && completion.reaped);
        assert!(!completion.stopped && !completion.drain_incomplete);
        assert!(completion.error.is_none());
    }

    #[tokio::test]
    async fn git_timeout_after_exit_marks_an_unfinished_drain_in_the_receipt() {
        let (child, stderr, output, mut reader) =
            finished_git(Ok(ManagedExit { code: Some(0) })).await;
        let control = ShellLifecycle::default();
        control.spawn(|| Ok(())).unwrap();
        let deadline = Instant::now() + Duration::from_millis(50);
        let run = supervise(child, &output, &control, deadline, 40, 128);
        let output_frame = read_blob(&mut reader, output.id);
        let (result, ()) = tokio::join!(run, output_frame);
        let completion = publish_terminal(result, output, &control, &mut reader).await;
        drop(stderr);
        assert!(completion.spawned && completion.reaped);
        assert!(!completion.stopped && completion.drain_incomplete);
        assert!(matches!(
            completion.error,
            Some(aleph_sandbox_provider_ipc::ExecutionFailure::Timeout { .. })
        ));
    }

    #[tokio::test]
    async fn git_cancel_during_drain_after_exit_reports_a_stopped_incomplete_receipt() {
        let (child, stderr, output, mut reader) =
            finished_git(Ok(ManagedExit { code: Some(0) })).await;
        let control = ShellLifecycle::default();
        control.spawn(|| Ok(())).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        let run = supervise(child, &output, &control, deadline, 40, 128);
        let cancel = async {
            read_blob(&mut reader, output.id).await;
            control.request_cancel();
        };
        let (result, ()) = tokio::join!(run, cancel);
        let completion = publish_terminal(result, output, &control, &mut reader).await;
        drop(stderr);
        assert_eq!(completion.exit_code, Some(0));
        assert!(completion.spawned && completion.reaped);
        assert!(completion.stopped && completion.drain_incomplete);
    }

    #[tokio::test]
    async fn git_failed_wait_stops_waiting_for_pipes_and_leaves_cleanup_unconfirmed() {
        let (child, _stderr, output, _reader) =
            finished_git(Err(io::Error::other("job accounting failed"))).await;
        let control = ShellLifecycle::default();
        control.spawn(|| Ok(())).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let result = tokio::time::timeout(
            Duration::from_secs(1),
            supervise(child, &output, &control, deadline, 40, 128),
        )
        .await
        .expect("wait failure must end drain without waiting for the execution deadline");
        assert!(
            matches!(result, Err(SandboxError::ExecutionFailed(reason)) if reason.contains("job accounting failed"))
        );
        assert!(control.was_spawned() && !control.was_reaped());
        assert!(!control.settled());
    }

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
}
