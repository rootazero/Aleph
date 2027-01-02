#[cfg(windows)]
#[path = "process/workspace.rs"]
mod workspace;

use std::collections::HashMap;
use std::path::Path;
use std::process::{ExitStatus, Stdio};
use std::time::{Duration, Instant};

#[cfg(windows)]
use aleph_sandbox_provider_ipc::capabilities::NetworkPolicy;
use aleph_sandbox_provider_ipc::capabilities::SandboxCapabilities;
use aleph_sandbox_provider_ipc::{
    read_frame, write_frame, ApprovedRoot, ExecutionFailure, ExecutionId, ExecutionMode,
    ExecutionPlan, OutputStream, SandboxEvent, SandboxRequest, StdinMode,
};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::time::timeout;

const GENERATION: u64 = 7;
const LIMIT: Duration = Duration::from_secs(10);

async fn read_provider_event(
    output: &mut (impl tokio::io::AsyncRead + Unpin),
    phase: &str,
    limit: Duration,
    started: Instant,
) -> std::io::Result<SandboxEvent> {
    let waiting = Instant::now();
    eprintln!(
        "provider IPC waiting for {phase}: elapsed={:?}",
        started.elapsed()
    );
    let event = match timeout(limit, read_frame(output)).await {
        Err(_) => Err((std::io::ErrorKind::TimedOut, "timed out")),
        Ok(Err(error)) => Err((error.kind(), "read failed")),
        Ok(Ok(None)) => Err((std::io::ErrorKind::UnexpectedEof, "closed")),
        Ok(Ok(Some(event))) => Ok(event),
    };
    let timing = format!(
        "elapsed={:?} wait={:?}",
        started.elapsed(),
        waiting.elapsed()
    );
    match event {
        Ok(event) => {
            eprintln!("provider IPC frame while waiting for {phase}: {timing}");
            Ok(event)
        }
        Err((kind, outcome)) => Err(std::io::Error::new(
            kind,
            format!("provider IPC {outcome} waiting for {phase}: {timing} kind={kind:?}"),
        )),
    }
}

#[tokio::test]
async fn provider_ipc_timeout_reports_the_wait_phase() {
    let (mut reader, writer) = tokio::io::duplex(64);
    let error = read_provider_event(
        &mut reader,
        "Hello",
        Duration::from_millis(1),
        Instant::now(),
    )
    .await
    .unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
    assert!(error.to_string().contains("timed out waiting for Hello"));

    drop(writer);
    let error = read_provider_event(&mut reader, "Hello", LIMIT, Instant::now())
        .await
        .unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::UnexpectedEof);
    assert!(error.to_string().contains("closed waiting for Hello"));
}

struct Provider {
    started: Instant,
    pid: u32,
    child: Child,
    input: ChildStdin,
    output: ChildStdout,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    descriptors: Option<aleph_sandbox_provider_ipc::workspace_fd::DescriptorSocket>,
}

impl Provider {
    async fn start() -> Self {
        Self::start_with_stderr(Stdio::inherit()).await
    }

    fn spawn(stderr: Stdio, observations: Option<&str>) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_aleph-sandbox-provider"));
        if let Some(version) = observations {
            command.env("ALEPH_SANDBOX_OBSERVATIONS", version);
        } else {
            command.env_remove("ALEPH_SANDBOX_OBSERVATIONS");
        }
        command
            .args(["serve", &GENERATION.to_string()])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(stderr)
            .kill_on_drop(true);
        #[cfg(windows)]
        command.env("ALEPH_SANDBOX_PROVIDER_STARTUP_TRACE", "1");
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        let (descriptors, inherited) = {
            use aleph_sandbox_provider_ipc::workspace_fd::{set_close_on_exec, DescriptorSocket};
            use std::os::fd::{AsRawFd, BorrowedFd};
            let (parent, inherited) = DescriptorSocket::pair().unwrap();
            let fd = inherited.as_fd().as_raw_fd();
            command.arg(fd.to_string());
            // SAFETY: the endpoint stays owned through spawn; fcntl is async-signal-safe.
            unsafe {
                command.pre_exec(move || set_close_on_exec(BorrowedFd::borrow_raw(fd), false));
            }
            (parent, inherited)
        };
        let started = Instant::now();
        eprintln!("provider IPC process spawn starting");
        let mut child = command.spawn().unwrap_or_else(|error| {
            panic!(
                "provider IPC process spawn failed: elapsed={:?} {error}",
                started.elapsed()
            )
        });
        let pid = child.id().unwrap();
        eprintln!(
            "provider IPC process spawned: pid={pid} elapsed={:?}",
            started.elapsed()
        );
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        drop(inherited);
        let output = child.stdout.take().unwrap();
        let input = child.stdin.take().unwrap();
        Self {
            started,
            pid,
            child,
            input,
            output,
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            descriptors: Some(descriptors),
        }
    }

    async fn start_with_stderr(stderr: Stdio) -> Self {
        let mut provider = Self::spawn(stderr, None);
        assert!(matches!(provider.event_at("Hello").await,
            SandboxEvent::Hello { provider, protocol, generation: GENERATION, modes, observations: None, .. }
            if provider == aleph_sandbox_provider_ipc::PROVIDER_ID
                && protocol == aleph_sandbox_provider_ipc::PROTOCOL_VERSION
                && modes == aleph_sandbox_provider_ipc::execution_modes()));
        provider
            .send(SandboxRequest::Configure {
                generation: GENERATION,
                config: Default::default(),
            })
            .await;
        assert!(matches!(
            provider.event_at("Configured").await,
            SandboxEvent::Configured {
                generation: GENERATION,
                native: None,
            }
        ));
        provider
    }

    async fn send(&mut self, request: SandboxRequest) {
        timeout(LIMIT, write_frame(&mut self.input, &request))
            .await
            .unwrap()
            .unwrap();
    }

    async fn event(&mut self) -> SandboxEvent {
        timeout(LIMIT, read_frame(&mut self.output))
            .await
            .unwrap()
            .unwrap()
            .unwrap()
    }

    async fn event_at(&mut self, phase: &str) -> SandboxEvent {
        match read_provider_event(&mut self.output, phase, LIMIT, self.started).await {
            Ok(event) => event,
            Err(error) => {
                eprintln!("{error} pid={}", self.pid);
                let exit = self.reap_after_ipc_failure().await;
                panic!("{error} pid={} cleanup={exit:?}", self.pid);
            }
        }
    }

    async fn reap_after_ipc_failure(&mut self) -> std::io::Result<ExitStatus> {
        let pid = self.pid;
        let status = self.child.try_wait();
        eprintln!("provider IPC process status before cleanup: pid={pid} status={status:?}");
        if let Ok(Some(status)) = status {
            return Ok(status);
        }
        let kill = self.child.start_kill();
        eprintln!("provider IPC process termination requested: pid={pid} result={kill:?}");
        Self::wait_for_exit(&mut self.child, pid, "cleanup").await
    }

    async fn wait_for_exit(
        child: &mut Child,
        pid: u32,
        phase: &str,
    ) -> std::io::Result<ExitStatus> {
        let waiting = Instant::now();
        eprintln!("provider IPC process wait starting: pid={pid} phase={phase}");
        let result = match timeout(LIMIT, child.wait()).await {
            Ok(status) => status,
            Err(error) => Err(std::io::Error::new(std::io::ErrorKind::TimedOut, error)),
        };
        eprintln!(
            "provider IPC process wait finished: pid={pid} phase={phase} wait={:?} result={result:?}",
            waiting.elapsed()
        );
        result
    }

    async fn event_json(&mut self) -> serde_json::Value {
        timeout(LIMIT, read_frame(&mut self.output))
            .await
            .unwrap()
            .unwrap()
            .unwrap()
    }

    async fn stop(mut self) {
        self.send(SandboxRequest::Stop {
            generation: GENERATION,
        })
        .await;
        assert!(matches!(
            self.event_at("Stop (Stopped)").await,
            SandboxEvent::Stopped {
                generation: GENERATION
            }
        ));
        drop(self.input);
        assert!(
            Self::wait_for_exit(&mut self.child, self.pid, "after Stopped")
                .await
                .unwrap()
                .success()
        );
    }
}

#[tokio::test]
async fn provider_ipc_failure_cleanup_reaps_a_provider_waiting_for_configure() {
    let mut provider = Provider::spawn(Stdio::inherit(), None);
    assert!(matches!(
        provider.event_at("Hello").await,
        SandboxEvent::Hello { .. }
    ));
    assert!(provider.child.try_wait().unwrap().is_none());
    let error = read_provider_event(
        &mut provider.output,
        "Configured",
        Duration::from_millis(1),
        provider.started,
    )
    .await
    .unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
    let status = provider.reap_after_ipc_failure().await.unwrap();
    assert!(!status.success());
    assert_eq!(provider.child.try_wait().unwrap(), Some(status));
    assert_eq!(provider.reap_after_ipc_failure().await.unwrap(), status);
}

#[cfg(windows)]
#[tokio::test]
async fn windows_provider_startup_trace_reaches_stderr_through_hello_flush() {
    use tokio::io::AsyncReadExt;

    let mut provider = Provider::start_with_stderr(Stdio::piped()).await;
    let mut stderr = provider.child.stderr.take().unwrap();
    let read_trace = tokio::spawn(async move {
        let mut trace = String::new();
        stderr.read_to_string(&mut trace).await?;
        Ok::<_, std::io::Error>(trace)
    });
    provider.stop().await;
    let trace = timeout(LIMIT, read_trace).await.unwrap().unwrap().unwrap();
    let mut lines = trace.lines();
    for phase in [
        "entered serve",
        "arguments validated",
        "protocol handles sealed",
        "tracing initialized",
        "runtime initialized",
        "writing Hello",
        "Hello flushed",
    ] {
        assert!(
            lines.any(|line| line.starts_with("provider IPC startup ") && line.ends_with(phase)),
            "missing or out-of-order stage {phase}"
        );
    }
}

fn plan(mode: ExecutionMode, root: &Path) -> ExecutionPlan {
    ExecutionPlan {
        mode,
        capabilities: SandboxCapabilities::strict(),
        root: ApprovedRoot {
            policy_root: root.to_owned(),
            cwd: root.to_owned(),
            #[cfg(target_os = "linux")]
            fixed_identity: None,
        },
        program: String::new(),
        args: Vec::new(),
        env: HashMap::new(),
        stdin: StdinMode::None,
        stdin_bytes: 0,
        timeout: LIMIT,
        expires_at: std::time::SystemTime::now() + LIMIT,
        max_output_bytes: 4096,
        live_output: true,
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[cfg_attr(target_os = "linux", ignore = "requires native bubblewrap")]
#[tokio::test]
async fn shell_channel_requires_live_core_at_process_creation() {
    exercise_spawn_receipts(1, false).await;
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[ignore = "release timing with a real local Provider"]
#[tokio::test]
async fn shell_channel_measure_spawn_receipts() {
    exercise_spawn_receipts(35, true).await;
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
async fn exercise_spawn_receipts(pairs: u64, measure: bool) {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().canonicalize().unwrap();
    let mut provider = Provider::start().await;
    for sequence in 1..=pairs * 2 {
        let pair = (sequence - 1) / 2;
        let allowed = (sequence % 2 == 0) != (pair % 2 == 1);
        let id = ExecutionId {
            generation: GENERATION,
            sequence,
        };
        let mut request = plan(ExecutionMode::Foreground, &workspace);
        request.program = "/usr/bin/true".into();
        request.live_output = false;
        use aleph_sandbox_provider_ipc::workspace_fd::RecordKind;
        use std::io::{Read, Write};
        let (mut core, child) = std::os::unix::net::UnixStream::pair().unwrap();
        core.set_read_timeout(Some(LIMIT)).unwrap();
        let start = std::time::Instant::now();
        let fd = std::fs::File::from(std::os::fd::OwnedFd::from(child));
        provider
            .descriptors
            .as_ref()
            .unwrap()
            .send(RecordKind::Spawn, id, &fd)
            .unwrap();
        provider
            .send(SandboxRequest::ExecuteOnReady {
                id,
                plan: Box::new(request),
            })
            .await;
        let mut event = [0];
        core.read_exact(&mut event).unwrap();
        assert_eq!(&event, b"R");
        drop(fd);
        let staged = start.elapsed();
        if allowed {
            core.write_all(b"G").unwrap();
            core.read_exact(&mut event).unwrap();
            assert_eq!(&event, b"D");
        }
        let grant = start.elapsed() - staged;
        drop(core);
        let mut ready = false;
        loop {
            match provider.event().await {
                SandboxEvent::Ready { id: received, .. } => {
                    assert_eq!(received, id);
                    ready = true;
                }
                SandboxEvent::OutputEof { id: received, .. } => assert_eq!(received, id),
                SandboxEvent::Finished {
                    id: received,
                    completion,
                } => {
                    assert_eq!(received, id);
                    assert_eq!(completion.spawned, allowed, "{completion:?}");
                    assert_eq!(completion.reaped, allowed);
                    assert_eq!(ready, allowed);
                    assert_eq!(completion.exit_code, allowed.then_some(0));
                    if measure {
                        let elapsed = start.elapsed();
                        println!(
                            "receipt,{pair},{sequence},{allowed},{},{},{}",
                            staged.as_nanos(),
                            if allowed { grant.as_nanos() } else { 0 },
                            elapsed.as_nanos()
                        );
                    }
                    break;
                }
                other => panic!("unexpected event {other:?}"),
            }
        }
    }
    provider.stop().await;
}

#[tokio::test]
async fn v5_wire_shape_without_native_observations() {
    let mut provider = Provider::spawn(Stdio::inherit(), None);
    let hello = provider.event_json().await;
    assert_eq!(
        hello,
        serde_json::json!({
            "event": "hello",
            "provider": "aleph-sandbox-provider",
            "protocol": 5,
            "generation": GENERATION,
            "modes": aleph_sandbox_provider_ipc::execution_modes(),
        })
    );
    provider
        .send(SandboxRequest::Configure {
            generation: GENERATION,
            config: Default::default(),
        })
        .await;
    assert_eq!(
        provider.event_json().await,
        serde_json::json!({"event": "configured", "generation": GENERATION})
    );
    provider.stop().await;
}

#[tokio::test]
async fn opted_in_provider_sends_native_preflight() {
    let mut provider = Provider::spawn(Stdio::inherit(), Some("1"));
    let hello = provider.event_json().await;
    assert_eq!(hello["observations"], "v1");
    provider
        .send(SandboxRequest::Configure {
            generation: GENERATION,
            config: Default::default(),
        })
        .await;
    let configured = provider.event_json().await;
    assert_eq!(configured["generation"], GENERATION);
    assert_eq!(
        configured["native"]["platform"],
        aleph_sandbox_provider_ipc::platform::sandbox_platform()
    );
    assert_eq!(
        configured["native"]["modes"].as_array().unwrap().len(),
        aleph_sandbox_provider_ipc::execution_modes().len()
    );
    provider.stop().await;
}

#[cfg(target_os = "linux")]
async fn linux_foreground(
    config: aleph_sandbox_provider_ipc::config::NativeSandboxConfig,
    observations: Option<&str>,
    proxied: bool,
) -> (serde_json::Value, aleph_sandbox_provider_ipc::Completion) {
    let root = tempfile::tempdir().unwrap();
    let mut provider = Provider::spawn(Stdio::inherit(), observations);
    assert!(matches!(provider.event().await, SandboxEvent::Hello { .. }));
    provider
        .send(SandboxRequest::Configure {
            generation: GENERATION,
            config,
        })
        .await;
    let configured = provider.event_json().await;
    let mut request = plan(ExecutionMode::Foreground, root.path());
    request.program = "/usr/bin/true".into();
    let _listener = if proxied {
        use aleph_sandbox_provider_ipc::{
            capabilities::NetworkPolicy,
            proxy::{ProxyRouteSpec, PROXY_ROUTE_SPEC_ENV},
        };
        let uds_path = root.path().join("proxy.sock");
        let listener = std::os::unix::net::UnixListener::bind(&uds_path).unwrap();
        request.capabilities.network = NetworkPolicy::AllowHosts {
            hosts: vec!["127.0.0.1".into()],
        };
        request.env.insert(
            PROXY_ROUTE_SPEC_ENV.into(),
            ProxyRouteSpec {
                uds_path,
                env_keys: vec!["HTTP_PROXY".into()],
            }
            .to_env_json()
            .unwrap(),
        );
        request.program = "/usr/bin/sh".into();
        request.args = vec![
            "-c".into(),
            r#"case "$HTTP_PROXY" in http://127.0.0.1:*) exit 0;; *) exit 1;; esac"#.into(),
        ];
        Some(listener)
    } else {
        None
    };
    let id = ExecutionId {
        generation: GENERATION,
        sequence: 1,
    };
    provider
        .send(SandboxRequest::Execute {
            id,
            plan: Box::new(request),
        })
        .await;
    let completion = loop {
        match provider.event().await {
            SandboxEvent::Finished {
                id: received,
                completion,
            } => {
                assert_eq!(received, id);
                break completion;
            }
            SandboxEvent::Output { stream, .. } | SandboxEvent::LiveOutput { stream, .. } => {
                provider
                    .send(SandboxRequest::OutputCredit { id, stream })
                    .await;
            }
            _ => {}
        }
    };
    provider.stop().await;
    (configured, completion)
}

#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "requires native bubblewrap and Landlock"]
async fn linux_native_completion_uses_the_private_init_receipt() {
    use aleph_sandbox_provider_ipc::{
        config::NativeSandboxConfig, LandlockState, NativeExecutionEvidence,
    };

    for (observations, require_landlock, proxied) in [
        (None, false, false),
        (Some("1"), false, false),
        (Some("1"), true, false),
        (Some("1"), true, true),
    ] {
        let mut config = NativeSandboxConfig::default();
        config.linux.require_landlock = require_landlock;
        let (configured, completed) = linux_foreground(config, observations, proxied).await;
        assert_eq!(completed.exit_code, Some(0), "{completed:?}");
        assert!(completed.spawned && completed.reaped, "{completed:?}");
        if observations.is_some() {
            assert!(
                matches!(
                    completed.native,
                    Some(NativeExecutionEvidence::LinuxLandlock(
                        LandlockState::Full | LandlockState::Partial
                    ))
                ),
                "{completed:?}"
            );
        } else {
            assert!(completed.native.is_none(), "{completed:?}");
        }
        eprintln!(
            "require_landlock={require_landlock} proxied={proxied} preflight={configured} completion={completed:?}"
        );
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "requires native bubblewrap to reach configured policy validation"]
async fn linux_configured_policy_refuses_without_a_process() {
    let config = aleph_sandbox_provider_ipc::config::NativeSandboxConfig {
        deny_read_globs: vec!["**/.sandbox-fixture".into()],
        ..Default::default()
    };
    let (configured, completed) = linux_foreground(config, Some("1"), false).await;
    let modes = configured["native"]["modes"].as_array().unwrap();
    let blocked = serde_json::json!({"state": "blocked", "reason": "deny_read_globs"});
    assert!(modes.iter().all(|mode| mode["outcome"] == blocked));
    assert!(matches!(
        &completed.error,
        Some(ExecutionFailure::UnsupportedPolicy { feature, .. }) if feature == "deny_read_globs"
    ));
    assert!(
        !completed.spawned && !completed.reaped && completed.native.is_none(),
        "{completed:?}"
    );
    eprintln!("preflight={configured} completion={completed:?}");
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn protected_read_root_refuses_before_starting_the_target() {
    let workspace = tempfile::tempdir().unwrap();
    let protected = workspace.path().join("private");
    std::fs::create_dir(&protected).unwrap();
    std::fs::write(protected.join("fixture"), "synthetic credential").unwrap();

    let mut provider = Provider::spawn(Stdio::inherit(), None);
    assert!(matches!(provider.event().await, SandboxEvent::Hello { .. }));
    let mut config =
        serde_json::to_value(aleph_sandbox_provider_ipc::config::NativeSandboxConfig::default())
            .unwrap();
    config["protected_read_paths"] = serde_json::json!([protected]);
    provider
        .send(SandboxRequest::Configure {
            generation: GENERATION,
            config: serde_json::from_value(config)
                .expect("provider supports fixed read protection"),
        })
        .await;
    assert!(matches!(
        provider.event().await,
        SandboxEvent::Configured { .. }
    ));
    let id = ExecutionId {
        generation: GENERATION,
        sequence: 1,
    };
    let mut request = plan(ExecutionMode::Foreground, workspace.path());
    request.program = if cfg!(windows) {
        "cmd.exe"
    } else {
        "/usr/bin/true"
    }
    .into();
    provider
        .send(SandboxRequest::Execute {
            id,
            plan: Box::new(request),
        })
        .await;
    let completion = loop {
        match provider.event().await {
            SandboxEvent::OutputEof { id: received, .. } => assert_eq!(received, id),
            SandboxEvent::Finished {
                id: received,
                completion,
            } => {
                assert_eq!(received, id);
                break completion;
            }
            event => panic!("protected workspace received a process event: {event:?}"),
        }
    };
    assert!(matches!(
        completion.error,
        Some(ExecutionFailure::UnsupportedPolicy { feature, .. }) if feature == "protected_read_paths"
    ));
    assert!(!completion.spawned && !completion.reaped);
    provider.stop().await;
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn seatbelt_denies_protected_child_of_a_readable_workspace() {
    let workspace = tempfile::tempdir().unwrap();
    let workspace = workspace.path().canonicalize().unwrap();
    let allowed = workspace.join("allowed.txt");
    let protected = workspace.join("protected.txt");
    std::fs::write(&allowed, b"public fixture\n").unwrap();
    std::fs::write(&protected, b"private fixture\n").unwrap();

    let mut provider = Provider::spawn(Stdio::inherit(), None);
    assert!(matches!(provider.event().await, SandboxEvent::Hello { .. }));
    provider
        .send(SandboxRequest::Configure {
            generation: GENERATION,
            config: aleph_sandbox_provider_ipc::config::NativeSandboxConfig {
                protected_read_paths: vec![protected.clone()],
                ..Default::default()
            },
        })
        .await;
    assert!(matches!(
        provider.event().await,
        SandboxEvent::Configured { .. }
    ));

    for (sequence, path, expected) in [(1, allowed, 0), (2, protected, 1)] {
        let id = ExecutionId {
            generation: GENERATION,
            sequence,
        };
        let mut request = plan(ExecutionMode::Foreground, &workspace);
        request.program = "/bin/cat".into();
        request.args = vec![path.into_os_string().into_string().unwrap()];
        request.live_output = false;
        provider
            .send(SandboxRequest::Execute {
                id,
                plan: Box::new(request),
            })
            .await;
        let mut stdout = Vec::new();
        loop {
            match provider.event().await {
                SandboxEvent::Ready { id: received, .. } => assert_eq!(received, id),
                SandboxEvent::Output {
                    id: received,
                    stream,
                    chunk,
                }
                | SandboxEvent::LiveOutput {
                    id: received,
                    stream,
                    chunk,
                } => {
                    assert_eq!(received, id);
                    if stream == OutputStream::Stdout {
                        stdout.extend(chunk.into_bytes());
                    }
                    provider
                        .send(SandboxRequest::OutputCredit { id, stream })
                        .await;
                }
                SandboxEvent::Finished {
                    id: received,
                    completion,
                } => {
                    assert_eq!(received, id);
                    assert!(completion.spawned && completion.reaped, "{completion:?}");
                    assert_eq!(completion.exit_code, Some(expected), "{completion:?}");
                    break;
                }
                SandboxEvent::OutputEof { id: received, .. } => assert_eq!(received, id),
                event => panic!("unexpected execution event: {event:?}"),
            }
        }
        let expected_stdout: &[u8] = if expected == 0 {
            b"public fixture\n"
        } else {
            b""
        };
        assert_eq!(stdout, expected_stdout);
    }
    provider.stop().await;
}

#[cfg(any(target_os = "windows", target_os = "linux"))]
#[tokio::test]
async fn refused_execution_has_no_pid_and_stale_controls_do_not_stop_the_provider() {
    let root = tempfile::tempdir().unwrap();
    let mut provider = Provider::start().await;
    let stale = ExecutionId {
        generation: GENERATION - 1,
        sequence: 1,
    };
    provider
        .send(SandboxRequest::Stop {
            generation: stale.generation,
        })
        .await;
    provider
        .send(SandboxRequest::Execute {
            id: stale,
            plan: Box::new(plan(ExecutionMode::Managed, root.path())),
        })
        .await;
    let id = ExecutionId {
        generation: GENERATION,
        sequence: 1,
    };
    provider
        .send(SandboxRequest::Execute {
            id,
            plan: Box::new(plan(ExecutionMode::Managed, root.path())),
        })
        .await;
    match provider.event().await {
        SandboxEvent::Finished {
            id: received,
            completion,
        } => {
            assert_eq!(received, id);
            assert!(!completion.spawned && !completion.reaped);
            assert!(matches!(
                completion.error,
                Some(ExecutionFailure::UnsupportedPolicy { .. })
            ));
        }
        event => panic!("refused execution reported a process event: {event:?}"),
    }
    provider.stop().await;
}

#[tokio::test]
async fn git_object_type_rejects_the_generic_execution_envelope() {
    let root = tempfile::tempdir().unwrap();
    let mut provider = Provider::start().await;
    let id = ExecutionId {
        generation: GENERATION,
        sequence: 1,
    };
    #[cfg(windows)]
    {
        use aleph_sandbox_provider_ipc::git_workspace::WorkspaceIdentity;
        let repository = root.path().join(".git");
        std::fs::create_dir(&repository).unwrap();
        // Even a fixed request with filesystem identities cannot admit a Windows Git job.
        // Its ID must remain available for the generic envelope refusal below.
        provider
            .send(SandboxRequest::ExecuteGitObjectType {
                id,
                root: root.path().to_owned(),
                identity: WorkspaceIdentity::open(root.path()).unwrap().0,
                repository: WorkspaceIdentity::open(&repository).unwrap().0,
                object_id_hex_len: 40,
                timeout: LIMIT,
                expires_at: std::time::SystemTime::now() + LIMIT,
                max_output_bytes: 128,
            })
            .await;
    }
    let mut execution = plan(ExecutionMode::GitObjectType, root.path());
    execution.program = "/usr/bin/true".into();
    execution.live_output = false;
    provider
        .send(SandboxRequest::Execute {
            id,
            plan: Box::new(execution),
        })
        .await;
    let mut eof = [false; 2];
    for _ in 0..2 {
        match provider.event().await {
            SandboxEvent::OutputEof {
                id: received,
                stream,
            } if received == id => {
                let index = usize::from(stream == OutputStream::Stderr);
                assert!(!eof[index], "duplicate EOF for {stream:?}");
                eof[index] = true;
            }
            event => panic!("expected EOF before the generic Git refusal: {event:?}"),
        }
    }
    let completion = match provider.event().await {
        SandboxEvent::Finished {
            id: received,
            completion,
        } if received == id => completion,
        event => panic!("expected the generic Git terminal refusal: {event:?}"),
    };
    assert!(!completion.spawned && !completion.reaped);
    #[cfg(windows)]
    assert!(matches!(
        completion.error,
        Some(ExecutionFailure::UnsupportedPolicy { ref feature, .. }) if feature == "GitObjectType"
    ));
    #[cfg(not(windows))]
    assert!(matches!(
        completion.error,
        Some(ExecutionFailure::CapabilityDenied { .. })
    ));
    provider.stop().await;
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn native_git_for_test() -> Option<std::path::PathBuf> {
    #[cfg(target_os = "macos")]
    let git = aleph_sandbox_provider_ipc::git_workspace::trusted_macos_git().ok();
    #[cfg(target_os = "linux")]
    let git = {
        use aleph_sandbox_provider_ipc::linux_preflight::{
            check_immutable_system_executable, BWRAP,
        };
        let git = "/usr/bin/git";
        if check_immutable_system_executable(BWRAP).is_err()
            || check_immutable_system_executable(git).is_err()
        {
            eprintln!("native Git tests require system Git and bwrap");
            return None;
        }
        Some(git.into())
    };
    if git.is_none() {
        eprintln!("native Git tests require system Git");
    }
    git
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test]
async fn git_object_type_refuses_replaced_repository_before_spawn() {
    use aleph_sandbox_provider_ipc::{
        git_workspace::{open_git_directory, WorkspaceIdentity},
        workspace_fd::{git_pipe, RecordKind},
    };

    if native_git_for_test().is_none() {
        return;
    }
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().canonicalize().unwrap();
    let git_dir = root.join(".git");
    std::fs::create_dir(&git_dir).unwrap();
    let (identity, workspace) = WorkspaceIdentity::open(&root).unwrap();
    let approved = open_git_directory(&workspace).unwrap();
    let repository = WorkspaceIdentity::from_file(&approved).unwrap();
    std::fs::rename(&git_dir, root.join("approved-repository")).unwrap();
    std::fs::create_dir(&git_dir).unwrap();
    identity.verify(&workspace, &root).unwrap();

    let id = ExecutionId {
        generation: GENERATION,
        sequence: 1,
    };
    let mut provider = Provider::start().await;
    let descriptors = provider.descriptors.as_ref().unwrap();
    #[cfg(target_os = "linux")]
    descriptors
        .send(RecordKind::Workspace, id, &workspace)
        .unwrap();
    let (reader, _writer) = git_pipe().unwrap();
    descriptors
        .send(RecordKind::GitReader, id, &reader)
        .unwrap();
    drop(reader);
    provider
        .send(SandboxRequest::ExecuteGitObjectType {
            id,
            root,
            identity,
            repository,
            object_id_hex_len: 40,
            timeout: LIMIT,
            expires_at: std::time::SystemTime::now() + LIMIT,
            max_output_bytes: 256,
        })
        .await;
    let completion = loop {
        match provider.event().await {
            SandboxEvent::OutputEof { id: job, .. } if job == id => {}
            SandboxEvent::Finished {
                id: job,
                completion,
            } if job == id => break completion,
            event => panic!("replaced Git repository produced an unexpected event: {event:?}"),
        }
    };
    assert!(!completion.spawned && !completion.reaped);
    assert!(
        matches!(
            completion.error,
            Some(ExecutionFailure::CapabilityDenied { ref reason })
                if reason.starts_with("fixed Git directory refused:")
        ),
        "{completion:?}"
    );
    provider.stop().await;
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test]
async fn git_object_type_keeps_writer_in_parent_and_drains_on_parent_eof() {
    use aleph_sandbox_provider_ipc::{
        git_workspace::{open_git_directory, WorkspaceIdentity},
        workspace_fd::RecordKind,
        StreamChunk,
    };
    use std::{io::Write, os::fd::AsRawFd};

    let Some(git) = native_git_for_test() else {
        return;
    };
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().canonicalize().unwrap();
    let invoke = |args: &[&str], stdin: &[u8]| {
        let mut cmd = std::process::Command::new(&git);
        let mut child = cmd
            .current_dir(&root)
            .env_clear()
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(stdin).unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    invoke(&["init", "--object-format=sha1"], b"");
    let blob = invoke(&["hash-object", "-w", "--stdin"], b"fixture");
    let tree = invoke(&["mktree"], format!("100644 blob {blob}\tx\n").as_bytes());
    let commit = invoke(
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit-tree",
            &tree,
        ],
        b"fixture\n",
    );
    invoke(
        &["update-ref", &format!("refs/replace/{commit}"), &blob],
        b"",
    );
    invoke(&["config", "core.repositoryformatversion", "1"], b"");
    invoke(&["config", "extensions.partialClone", "origin"], b"");
    invoke(&["config", "remote.origin.promisor", "true"], b"");
    invoke(
        &["config", "remote.origin.url", "ext::unsupported-transport"],
        b"",
    );
    let (identity, _workspace) = WorkspaceIdentity::open(&root).unwrap();
    let approved = open_git_directory(&_workspace).unwrap();
    let repository = WorkspaceIdentity::from_file(&approved).unwrap();
    let request = |id| SandboxRequest::ExecuteGitObjectType {
        id,
        root: root.clone(),
        identity,
        repository,
        object_id_hex_len: 40,
        timeout: LIMIT,
        expires_at: std::time::SystemTime::now() + LIMIT,
        max_output_bytes: 256,
    };
    let id = ExecutionId {
        generation: GENERATION,
        sequence: 1,
    };
    let mut provider = Provider::start().await;
    #[cfg(target_os = "linux")]
    provider
        .descriptors
        .as_ref()
        .unwrap()
        .send(RecordKind::Workspace, id, &_workspace)
        .unwrap();
    let (reader, mut writer) = aleph_sandbox_provider_ipc::workspace_fd::git_pipe().unwrap();
    provider
        .descriptors
        .as_ref()
        .unwrap()
        .send(RecordKind::GitReader, id, &reader)
        .unwrap();
    drop(reader);
    provider.send(request(id)).await;
    assert!(matches!(provider.event().await, SandboxEvent::Ready { id: job, .. } if job == id));
    let descriptors = provider.descriptors.as_ref().unwrap();
    // SAFETY: the writer is owned by this test.
    let fd_flags = unsafe { libc::fcntl(writer.as_raw_fd(), libc::F_GETFD) };
    assert!(fd_flags >= 0 && fd_flags & libc::FD_CLOEXEC != 0);
    let mut other = tokio::process::Command::new("/bin/sleep")
        .arg("60")
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    // SAFETY: the File owns the descriptor through fcntl.
    let status_flags = unsafe { libc::fcntl(writer.as_raw_fd(), libc::F_GETFL) };
    assert!(status_flags >= 0 && status_flags & libc::O_NONBLOCK != 0);
    assert_eq!(
        descriptors
            .receive(RecordKind::FixedStdin, id)
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::WouldBlock
    );

    provider
        .send(SandboxRequest::Stdin {
            id,
            chunk: StreamChunk::new(format!("{tree}\n").into_bytes()).unwrap(),
        })
        .await;
    provider.send(SandboxRequest::StdinEof { id }).await;
    for (oid, expected) in [(commit, "commit\n"), (tree, "tree\n"), (blob, "blob\n")] {
        assert_eq!(writer.write(format!("{oid}\n").as_bytes()).unwrap(), 41);
        match provider.event().await {
            SandboxEvent::Output {
                id: job,
                stream: OutputStream::Stdout,
                chunk,
            } if job == id => {
                assert_eq!(chunk.into_bytes(), expected.as_bytes());
            }
            event => panic!("unexpected Git input response: {event:?}"),
        }
        provider
            .send(SandboxRequest::OutputCredit {
                id,
                stream: OutputStream::Stdout,
            })
            .await;
    }
    assert_eq!(
        writer
            .write(format!("{}\n", "0".repeat(40)).as_bytes())
            .unwrap(),
        41
    );
    drop(writer);
    let mut tail = false;
    let mut eofs = Vec::new();
    loop {
        match provider.event().await {
            SandboxEvent::Output {
                id: job,
                stream: OutputStream::Stdout,
                chunk,
            } if job == id && !tail => {
                assert_eq!(chunk.into_bytes(), b"missing\n");
                tail = true;
            }
            SandboxEvent::OutputEof { id: job, stream } if job == id => eofs.push(stream),
            SandboxEvent::Finished {
                id: job,
                completion,
            } if job == id => {
                assert!(tail);
                assert_eq!(eofs.len(), 2);
                assert_ne!(eofs[0], eofs[1]);
                assert!(completion.spawned && completion.reaped && !completion.stopped);
                assert!(completion.error.is_none(), "{completion:?}");
                assert_eq!(completion.exit_code, Some(0));
                break;
            }
            event => panic!("unexpected Git EOF event: {event:?}"),
        }
    }
    assert!(other.try_wait().unwrap().is_none());
    other.kill().await.unwrap();
    // A completed execution ID stays retired even with fresh input descriptors.
    let descriptors = provider.descriptors.as_ref().unwrap();
    #[cfg(target_os = "linux")]
    descriptors
        .send(RecordKind::Workspace, id, &_workspace)
        .unwrap();
    let (replay_reader, replay_writer) =
        aleph_sandbox_provider_ipc::workspace_fd::git_pipe().unwrap();
    descriptors
        .send(RecordKind::GitReader, id, &replay_reader)
        .unwrap();
    drop(replay_reader);
    provider.send(request(id)).await;
    let replay = timeout(Duration::from_millis(250), provider.event()).await;
    assert!(
        replay.is_err(),
        "completed Git ID produced a replay event: {replay:?}"
    );
    drop(replay_writer);
    provider.stop().await;

    #[cfg(target_os = "macos")]
    {
        let mut provider = Provider::start().await;
        drop(provider.descriptors.take());
        provider.send(request(id)).await;
        loop {
            match provider.event().await {
                SandboxEvent::OutputEof { id: job, .. } if job == id => {}
                SandboxEvent::Finished {
                    id: job,
                    completion,
                } if job == id => {
                    assert!(!completion.spawned && completion.error.is_some());
                    break;
                }
                event => panic!("missing Git reader: {event:?}"),
            }
        }
        provider.stop().await;
    }
}

#[tokio::test]
async fn parent_disconnect_exits_provider() {
    let Provider {
        mut child,
        input,
        mut output,
        ..
    } = Provider::start().await;
    drop(input);
    assert!(timeout(LIMIT, read_frame::<_, SandboxEvent>(&mut output))
        .await
        .unwrap()
        .unwrap()
        .is_none());
    assert!(timeout(LIMIT, child.wait())
        .await
        .unwrap()
        .unwrap()
        .success());
}

#[cfg(windows)]
#[tokio::test]
async fn windows_native_output_remains_separate_until_both_eofs() {
    let root = tempfile::tempdir().unwrap();
    let mut provider = observed_windows_provider(Default::default()).await;
    let id = ExecutionId {
        generation: GENERATION,
        sequence: 1,
    };
    let mut plan = plan(ExecutionMode::ControlledShell, root.path());
    plan.program = std::env::var("COMSPEC").expect("Windows command interpreter");
    plan.capabilities.spawn_subprocess = true;
    plan.capabilities.network = NetworkPolicy::AllowAll;
    plan.live_output = false;
    plan.args = ["/D", "/C", "echo stdout& echo stderr 1>&2"]
        .map(str::to_owned)
        .into();
    provider
        .send(SandboxRequest::Execute {
            id,
            plan: Box::new(plan),
        })
        .await;
    assert!(
        matches!(provider.event().await, SandboxEvent::Ready { id: received, service_pid: None } if received == id)
    );
    provider
        .send(SandboxRequest::Cancel {
            id: ExecutionId {
                generation: GENERATION - 1,
                sequence: 1,
            },
        })
        .await;
    let bytes = collect_windows_output(&mut provider, id).await;
    assert_eq!(bytes[0], [b"stdout".as_slice(), &[13, 10]].concat());
    let stderr = [b"stderr ".as_slice(), &[13, 10]].concat();
    assert!(
        bytes[1].ends_with(&stderr),
        "{:?}",
        String::from_utf8_lossy(&bytes[1])
    );
    provider.stop().await;
}

#[cfg(windows)]
async fn collect_windows_output(provider: &mut Provider, id: ExecutionId) -> [Vec<u8>; 2] {
    let mut bytes = [Vec::new(), Vec::new()];
    let mut eof = [false; 2];
    loop {
        match provider.event().await {
            SandboxEvent::Output {
                id: received,
                stream,
                chunk,
            } => {
                assert_eq!(received, id);
                let i = usize::from(stream == OutputStream::Stderr);
                assert!(!eof[i]);
                bytes[i].extend(chunk.into_bytes());
                provider
                    .send(SandboxRequest::OutputCredit { id, stream })
                    .await;
            }
            SandboxEvent::OutputEof {
                id: received,
                stream,
            } => {
                assert_eq!(received, id);
                let i = usize::from(stream == OutputStream::Stderr);
                assert!(!eof[i]);
                eof[i] = true;
            }
            SandboxEvent::Finished {
                id: received,
                completion,
            } => {
                assert_eq!(received, id);
                assert_eq!(eof, [true; 2]);
                assert!(completion.reaped && !completion.stopped, "{completion:?}");
                assert_eq!(completion.exit_code, Some(0), "{completion:?}, {bytes:?}");
                assert_eq!(completion.native, Some(aleph_sandbox_provider_ipc::NativeExecutionEvidence::WindowsLauncherJobAssigned));
                break;
            }
            event => panic!("unexpected native execution event: {event:?}"),
        }
    }
    bytes
}

#[cfg(windows)]
async fn observed_windows_provider(
    config: aleph_sandbox_provider_ipc::config::NativeSandboxConfig,
) -> Provider {
    let mut provider = Provider::spawn(Stdio::inherit(), Some("1"));
    assert!(matches!(
        provider.event().await,
        SandboxEvent::Hello {
            observations: Some(_),
            ..
        }
    ));
    provider
        .send(SandboxRequest::Configure {
            generation: GENERATION,
            config,
        })
        .await;
    assert!(matches!(
        provider.event().await,
        SandboxEvent::Configured {
            native: Some(_),
            ..
        }
    ));
    provider
}

#[cfg(windows)]
async fn app_container_output(mut plan: ExecutionPlan) -> Vec<u8> {
    plan.capabilities.spawn_subprocess = true;
    plan.live_output = false;
    let mut config = aleph_sandbox_provider_ipc::config::NativeSandboxConfig::default();
    config.windows.require_app_container = true;
    let mut provider = observed_windows_provider(config).await;
    let id = ExecutionId {
        generation: GENERATION,
        sequence: 1,
    };
    provider
        .send(SandboxRequest::Execute {
            id,
            plan: Box::new(plan),
        })
        .await;
    assert!(
        matches!(provider.event().await, SandboxEvent::Ready { id: received, .. } if received == id)
    );
    let [stdout, _] = collect_windows_output(&mut provider, id).await;
    provider.stop().await;
    stdout
}

#[cfg(windows)]
fn assert_private_root_removed(path: &Path) {
    let temp = std::env::temp_dir();
    let root = path
        .ancestors()
        .find(|p| p.parent() == Some(temp.as_path()))
        .unwrap();
    assert!(!root.try_exists().unwrap());
}

#[cfg(windows)]
async fn app_container_cmd_local(root: &Path, env: HashMap<String, String>) -> std::path::PathBuf {
    let mut plan = plan(ExecutionMode::ControlledShell, root);
    plan.program = std::env::var("COMSPEC").unwrap();
    plan.args = ["/D", "/U", "/C", "echo %LOCALAPPDATA%"]
        .map(str::to_owned)
        .into();
    plan.env = env;
    let bytes = app_container_output(plan).await;
    let words: Vec<_> = bytes
        .chunks_exact(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .collect();
    String::from_utf16(&words).unwrap().trim().into()
}

#[cfg(windows)]
#[tokio::test]
async fn windows_app_container_empty_env_cmd() {
    let root = tempfile::tempdir().unwrap();
    let local = app_container_cmd_local(root.path(), HashMap::new()).await;
    assert!(local.ends_with("AC"));
    assert_private_root_removed(&local);
}

#[cfg(windows)]
fn fixture_powershell() -> std::process::Command {
    std::process::Command::new(
        Path::new(&std::env::var_os("ProgramFiles").unwrap()).join("PowerShell/7/pwsh.exe"),
    )
}

#[cfg(windows)]
fn pwsh_plan(root: &Path) -> ExecutionPlan {
    let mut plan = plan(ExecutionMode::ControlledShell, root);
    plan.program = fixture_powershell()
        .get_program()
        .to_string_lossy()
        .into_owned();
    plan.args = [
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        r#"
        $ExecutionContext.SessionState.LanguageMode
        $env:USERPROFILE
        $env:LOCALAPPDATA
        $env:TEMP
        $env:TMP
        Test-Path -LiteralPath $env:TEMP -PathType Container
        Test-Path -LiteralPath $env:TMP -PathType Container
    "#,
    ]
    .map(str::to_owned)
    .into();
    plan
}

#[cfg(windows)]
#[tokio::test]
async fn windows_app_container_empty_env_pwsh() {
    let root = tempfile::tempdir().unwrap();
    let output = String::from_utf8(app_container_output(pwsh_plan(root.path())).await).unwrap();
    let lines: Vec<_> = output.lines().collect();
    assert_eq!(lines[0], "ConstrainedLanguage");
    assert_eq!(&lines[5..], &["True", "True"]);
    let profile = Path::new(lines[1]);
    assert_eq!(profile.parent(), Some(std::env::temp_dir().as_path()));
    assert_private_root_removed(profile);
    for dir in &lines[2..5] {
        assert!(Path::new(dir).starts_with(profile));
    }
}

#[cfg(windows)]
#[tokio::test]
async fn windows_app_container_preserves_explicit_mixed_case_paths() {
    let root = tempfile::tempdir().unwrap();
    let explicit = tempfile::tempdir().unwrap();
    let value = explicit.path().display().to_string();
    let env = HashMap::from([("LocalAppData".into(), value.clone())]);
    let local = app_container_cmd_local(root.path(), env).await;
    assert!(local.starts_with(explicit.path()));
    let mut plan = pwsh_plan(root.path());
    plan.env.insert("UserProfile".into(), value);
    let output = String::from_utf8(app_container_output(plan).await).unwrap();
    let mut lines = output.lines();
    assert_eq!(lines.next(), Some("ConstrainedLanguage"));
    assert_eq!(Path::new(lines.next().unwrap()), explicit.path());
    assert!(explicit.path().is_dir());
}

#[cfg(windows)]
async fn windows_live_child_with_output_credit_withheld(
    mut provider: Provider,
    require_mapping: bool,
) -> (
    Provider,
    ExecutionId,
    tempfile::TempDir,
    Vec<std::os::windows::io::OwnedHandle>,
) {
    use std::os::windows::io::FromRawHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE};

    let root = tempfile::tempdir().unwrap();
    let id = ExecutionId {
        generation: GENERATION,
        sequence: 1,
    };
    let mut plan = windows_blocked_output_plan(root.path());
    if require_mapping {
        plan.capabilities.network = NetworkPolicy::None;
        for key in ["SYSTEMROOT", "WINDIR"] {
            plan.env.insert(key.into(), std::env::var(key).unwrap());
        }
        for key in ["USERPROFILE", "LOCALAPPDATA", "APPDATA", "TEMP", "TMP"] {
            plan.env
                .insert(key.into(), root.path().display().to_string());
        }
    }
    provider
        .send(SandboxRequest::Execute {
            id,
            plan: Box::new(plan),
        })
        .await;
    assert!(
        matches!(provider.event_at("Ready").await, SandboxEvent::Ready { id: received, .. } if received == id)
    );
    let SandboxEvent::LivePid { id: received, pid } = provider.event_at("LivePid").await else {
        panic!("live PID missing")
    };
    assert_eq!(received, id);
    // SAFETY: the wrapper PID comes from the current provider.
    let process = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
    assert!(!process.is_null());
    // SAFETY: OpenProcess returned a new handle, now owned by this guard.
    let process = unsafe { std::os::windows::io::OwnedHandle::from_raw_handle(process) };
    loop {
        match provider.event_at("output (before Cancel)").await {
            SandboxEvent::LiveOutput {
                id: received,
                stream: OutputStream::Stdout,
                ..
            } if received == id => break,
            SandboxEvent::LiveOutput {
                id: received,
                stream,
                ..
            } if received == id => {
                provider
                    .send(SandboxRequest::OutputCredit { id, stream })
                    .await;
            }
            _ => panic!("native child did not stay live long enough to test cancellation"),
        }
    }
    let target = windows_child_in_wrapper(pid);
    (provider, id, root, vec![process, target])
}

#[cfg(windows)]
fn windows_child_in_wrapper(wrapper: u32) -> std::os::windows::io::OwnedHandle {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::Foundation::{INVALID_HANDLE_VALUE, STILL_ACTIVE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
    };

    // SAFETY: the snapshot and verified child process are independently owned handles.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        assert_ne!(snapshot, INVALID_HANDLE_VALUE);
        let snapshot = OwnedHandle::from_raw_handle(snapshot);
        let mut entry = PROCESSENTRY32W::default();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let console: Vec<_> = "conhost.exe\0".encode_utf16().collect();
        let mut next = Process32FirstW(snapshot.as_raw_handle(), &mut entry);
        while next != 0 {
            if entry.th32ParentProcessID == wrapper && !entry.szExeFile.starts_with(&console) {
                let process = OpenProcess(
                    PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION,
                    0,
                    entry.th32ProcessID,
                );
                assert!(!process.is_null());
                let process = OwnedHandle::from_raw_handle(process);
                let mut status = 0;
                assert_ne!(GetExitCodeProcess(process.as_raw_handle(), &mut status), 0);
                assert_eq!(status, STILL_ACTIVE as u32);
                return process;
            }
            next = Process32NextW(snapshot.as_raw_handle(), &mut entry);
        }
    }
    panic!("native sandbox wrapper had no inner process after its stdout witness");
}

#[cfg(windows)]
fn assert_windows_process_exited(process: &std::os::windows::io::OwnedHandle) {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
    use windows_sys::Win32::System::Threading::WaitForSingleObject;

    // SAFETY: this valid handle remains owned until the wait call returns.
    let exited = unsafe { WaitForSingleObject(process.as_raw_handle(), 4000) };
    assert_eq!(
        exited, WAIT_OBJECT_0,
        "native child did not exit with output credits withheld"
    );
}

#[cfg(windows)]
#[tokio::test]
async fn windows_native_cancel_reaps_a_live_child_with_output_credit_withheld() {
    let (mut provider, id, _root, process) =
        windows_live_child_with_output_credit_withheld(Provider::start().await, false).await;
    let start = std::time::Instant::now();
    provider.send(SandboxRequest::Cancel { id }).await;
    for process in &process {
        assert_windows_process_exited(process);
    }
    let elapsed = start.elapsed();
    eprintln!("cancel to native tree exit: {elapsed:?}");
    assert!(
        elapsed < std::time::Duration::from_secs(2),
        "tree exit waited for the pipe drain deadline"
    );
    for stream in [OutputStream::Stdout, OutputStream::Stderr] {
        provider
            .send(SandboxRequest::OutputCredit { id, stream })
            .await;
    }
    let mut eof = [false; 2];
    loop {
        match provider.event_at("terminal (after Cancel)").await {
            SandboxEvent::OutputEof {
                id: received,
                stream,
            } => {
                assert_eq!(received, id);
                let seen = &mut eof[usize::from(stream == OutputStream::Stderr)];
                assert!(!*seen);
                *seen = true;
            }
            SandboxEvent::LiveOutput { stream, .. } => {
                provider
                    .send(SandboxRequest::OutputCredit { id, stream })
                    .await
            }
            SandboxEvent::Finished {
                id: received,
                completion,
            } => {
                assert_eq!(received, id);
                assert_eq!(eof, [true; 2]);
                assert!(completion.spawned && completion.stopped && completion.reaped);
                break;
            }
            _ => {}
        }
    }
    provider.stop().await;
}

#[cfg(windows)]
#[tokio::test]
async fn windows_parent_disconnect_reaps_a_live_child() {
    let (provider, _, _root, process) =
        windows_live_child_with_output_credit_withheld(Provider::start().await, false).await;
    let Provider {
        mut child, input, ..
    } = provider;
    drop(input);
    for process in &process {
        assert_windows_process_exited(process);
    }
    assert!(timeout(LIMIT, child.wait())
        .await
        .unwrap()
        .unwrap()
        .success());
}

#[cfg(any(windows, target_os = "linux"))]
#[tokio::test]
async fn broken_output_exits_while_the_parent_keeps_stdin_open() {
    let root = tempfile::tempdir().unwrap();
    let Provider {
        mut child,
        mut input,
        output,
        ..
    } = Provider::start().await;
    drop(output);
    let id = ExecutionId {
        generation: GENERATION,
        sequence: 1,
    };
    write_frame(
        &mut input,
        &SandboxRequest::Execute {
            id,
            plan: Box::new(plan(ExecutionMode::Managed, root.path())),
        },
    )
    .await
    .unwrap();
    let status = timeout(LIMIT, child.wait())
        .await
        .expect("provider exits with stdin still open")
        .unwrap();
    assert!(!status.success());
    drop(input);
}

#[cfg(windows)]
fn windows_blocked_output_plan(root: &Path) -> ExecutionPlan {
    let mut command = plan(ExecutionMode::ControlledShell, root);
    command.program = std::env::var("COMSPEC").expect("Windows command interpreter");
    command.capabilities.spawn_subprocess = true;
    command.capabilities.network = NetworkPolicy::AllowAll;
    command.args = [
        "/D",
        "/C",
        "for /L %i in (1,1,1000000) do @echo blocked-output",
    ]
    .map(str::to_owned)
    .into();
    command.timeout = Duration::from_secs(30);
    command.expires_at = std::time::SystemTime::now() + command.timeout;
    command
}

#[cfg(windows)]
#[tokio::test]
async fn exact_job_budget_allows_cancel_immediate_reuse_and_stop() {
    use aleph_sandbox_provider_ipc::MAX_IN_FLIGHT_JOBS;

    let root = tempfile::tempdir().unwrap();
    let mut provider = Provider::start().await;
    let budget = MAX_IN_FLIGHT_JOBS as u64;
    for sequence in 1..=budget {
        let id = ExecutionId {
            generation: GENERATION,
            sequence,
        };
        provider
            .send(SandboxRequest::Execute {
                id,
                plan: Box::new(windows_blocked_output_plan(root.path())),
            })
            .await;
    }
    // Allow real readiness/PID reports to accumulate while the output is unread.
    tokio::time::sleep(Duration::from_millis(450)).await;
    let mut active = std::collections::HashSet::new();
    let mut output = std::collections::HashSet::new();
    while active.len() < MAX_IN_FLIGHT_JOBS || output.len() < MAX_IN_FLIGHT_JOBS {
        match provider.event().await {
            SandboxEvent::LivePid { id, .. } => {
                active.insert(id);
            }
            SandboxEvent::LiveOutput {
                id,
                stream: OutputStream::Stdout,
                ..
            } => {
                output.insert(id);
            }
            SandboxEvent::Finished { id, completion } => {
                panic!("job {id:?} did not stay live: {completion:?}")
            }
            _ => {}
        }
    }
    assert_eq!(active, output);
    let id = ExecutionId {
        generation: GENERATION,
        sequence: budget,
    };
    provider.send(SandboxRequest::Cancel { id }).await;
    loop {
        match provider.event().await {
            SandboxEvent::LiveOutput {
                id: reported,
                stream,
                ..
            }
            | SandboxEvent::Output {
                id: reported,
                stream,
                ..
            } if reported == id => {
                provider
                    .send(SandboxRequest::OutputCredit { id, stream })
                    .await;
            }
            SandboxEvent::Finished {
                id: reported,
                completion,
            } if reported == id => {
                assert!(
                    completion.spawned && completion.reaped && completion.stopped,
                    "{completion:?}"
                );
                break;
            }
            _ => {}
        }
    }
    let replacement = ExecutionId {
        generation: GENERATION,
        sequence: budget + 1,
    };
    let mut command = windows_blocked_output_plan(root.path());
    command.args = ["/D", "/C", "echo replacement-job"]
        .map(str::to_owned)
        .into();
    command.live_output = false;
    provider
        .send(SandboxRequest::Execute {
            id: replacement,
            plan: Box::new(command),
        })
        .await;
    let mut bytes = Vec::new();
    let mut eof = [false; 2];
    loop {
        match provider.event().await {
            SandboxEvent::Output { id, stream, chunk } if id == replacement => {
                if stream == OutputStream::Stdout {
                    bytes.extend(chunk.into_bytes());
                }
                provider
                    .send(SandboxRequest::OutputCredit { id, stream })
                    .await;
            }
            SandboxEvent::OutputEof { id, stream } if id == replacement => {
                eof[usize::from(stream == OutputStream::Stderr)] = true;
            }
            SandboxEvent::Finished { id, completion } if id == replacement => {
                assert!(completion.spawned && completion.reaped, "{completion:?}");
                assert_eq!(completion.exit_code, Some(0));
                break;
            }
            _ => {}
        }
    }
    assert_eq!(eof, [true; 2]);
    assert!(String::from_utf8_lossy(&bytes).contains("replacement-job"));
    provider
        .send(SandboxRequest::Stop {
            generation: GENERATION,
        })
        .await;
    while !matches!(
        provider.event().await,
        SandboxEvent::Stopped {
            generation: GENERATION
        }
    ) {}
    assert!(timeout(LIMIT, provider.child.wait())
        .await
        .unwrap()
        .unwrap()
        .success());
}

#[cfg(windows)]
fn live_app_container_mapping(target: &std::os::windows::io::OwnedHandle) -> Vec<u16> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::{
            Authorization::ConvertSidToStringSidW, GetTokenInformation, TokenAppContainerSid,
            TOKEN_APPCONTAINER_INFORMATION, TOKEN_QUERY,
        },
        System::Threading::OpenProcessToken,
    };
    let mut token = std::ptr::null_mut();
    // SAFETY: the target is live and the token handle is owned on success.
    let token = unsafe {
        assert_ne!(
            OpenProcessToken(target.as_raw_handle(), TOKEN_QUERY, &mut token),
            0
        );
        OwnedHandle::from_raw_handle(token)
    };
    let mut data = [0usize; 64];
    let mut size = 0;
    let mut text = std::ptr::null_mut();
    let mut key: Vec<_> = r"Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppContainer\Mappings\".encode_utf16().collect();
    // SAFETY: the aligned buffer holds the information header and its inline SID.
    // The SID remains live and the returned string is LocalAlloc-owned.
    unsafe {
        assert_ne!(
            GetTokenInformation(
                token.as_raw_handle(),
                TokenAppContainerSid,
                data.as_mut_ptr().cast(),
                std::mem::size_of_val(&data) as u32,
                &mut size
            ),
            0
        );
        let sid = (*data.as_ptr().cast::<TOKEN_APPCONTAINER_INFORMATION>()).TokenAppContainer;
        assert!(!sid.is_null());
        assert_ne!(ConvertSidToStringSidW(sid, &mut text), 0);
        let mut cursor = text;
        while *cursor != 0 {
            key.push(*cursor);
            cursor = cursor.add(1);
        }
        LocalFree(text.cast());
    }
    key.push(0);
    key
}

#[cfg(windows)]
fn mapping_exists(key: &[u16]) -> bool {
    use windows_sys::Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS},
        System::Registry::{RegCloseKey, RegOpenKeyExW, HKEY_CURRENT_USER, KEY_READ},
    };
    let mut handle = std::ptr::null_mut();
    // SAFETY: the key is NUL terminated and a successful open owns one handle.
    match unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, key.as_ptr(), 0, KEY_READ, &mut handle) } {
        ERROR_FILE_NOT_FOUND => false,
        ERROR_SUCCESS => {
            unsafe { RegCloseKey(handle) };
            true
        }
        error => panic!("cannot query AppContainer mapping: {error}"),
    }
}

#[cfg(windows)]
#[tokio::test]
async fn raw_peer_above_job_budget_fails_closed_and_reaps_live_child() {
    check_job_budget_termination(false).await;
}

#[cfg(windows)]
#[tokio::test]
async fn job_budget_termination_removes_live_app_container_mapping() {
    check_job_budget_termination(true).await;
}

#[cfg(windows)]
async fn check_job_budget_termination(require_mapping: bool) {
    use aleph_sandbox_provider_ipc::MAX_IN_FLIGHT_JOBS;
    use tokio::io::AsyncReadExt;

    let provider = Provider::start_with_stderr(Stdio::piped()).await;
    let (mut provider, _, root, processes) =
        windows_live_child_with_output_credit_withheld(provider, require_mapping).await;
    let mapping = require_mapping.then(|| {
        let key = live_app_container_mapping(&processes[1]);
        assert!(mapping_exists(&key));
        key
    });
    let mut stderr = provider.child.stderr.take().unwrap();
    let mut diagnostic = String::new();
    for sequence in 2..=MAX_IN_FLIGHT_JOBS as u64 + 1 {
        let id = ExecutionId {
            generation: GENERATION,
            sequence,
        };
        provider
            .send(SandboxRequest::Execute {
                id,
                plan: Box::new(windows_blocked_output_plan(root.path())),
            })
            .await;
    }
    let (status, read) = timeout(LIMIT, async {
        tokio::join!(
            provider.child.wait(),
            stderr.read_to_string(&mut diagnostic)
        )
    })
    .await
    .unwrap();
    read.unwrap();
    assert!(!status.unwrap().success());
    assert!(
        diagnostic.contains("sandbox peer exceeded the per-generation job budget"),
        "{diagnostic}"
    );
    for process in &processes {
        assert_windows_process_exited(process);
    }
    if let Some(mapping) = mapping {
        assert!(
            !mapping_exists(&mapping),
            "live target profile leaked after job termination"
        );
    }
}

#[cfg(all(debug_assertions, any(target_os = "linux", target_os = "macos")))]
#[tokio::test]
async fn shell_policy_terminal_git_round_trips_and_reaps() {
    use aleph_sandbox_provider_ipc::{
        capabilities::TerminalAdapter,
        git_workspace::{open_git_directory, WorkspaceIdentity},
        ObservationVersion, PreflightOutcome, TerminalFrame, TerminalLaunch, TerminalState,
    };
    let Some(git) = native_git_for_test() else {
        return;
    };
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().canonicalize().unwrap();
    let invoke = |args: &[&str]| {
        let output = std::process::Command::new(&git)
            .current_dir(&root)
            .env_clear()
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success());
        String::from_utf8(output.stdout).unwrap().trim().to_string()
    };
    invoke(&["init", "--object-format=sha1"]);
    let oid = invoke(&["hash-object", "-w", "--stdin"]);
    let (identity, _workspace) = WorkspaceIdentity::open(&root).unwrap();
    let repository =
        WorkspaceIdentity::from_file(&open_git_directory(&_workspace).unwrap()).unwrap();
    let mut provider = Provider::spawn(Stdio::inherit(), Some(ObservationVersion::V1_ENV_VALUE));
    let SandboxEvent::Hello {
        terminal_adapters, ..
    } = provider.event().await
    else {
        panic!()
    };
    assert_eq!(terminal_adapters, [TerminalAdapter::GitObjectType]);
    provider
        .send(SandboxRequest::Configure {
            generation: GENERATION,
            config: Default::default(),
        })
        .await;
    let SandboxEvent::Configured {
        native: Some(native),
        ..
    } = provider.event().await
    else {
        panic!()
    };
    assert!(
        native
            .modes
            .iter()
            .any(|entry| entry.mode == ExecutionMode::GitObjectType
                && entry.outcome == PreflightOutcome::PreconditionsChecked),
        "fixed Git sandbox preflight required"
    );
    for sequence in 1..=4 {
        let id = ExecutionId {
            generation: GENERATION,
            sequence,
        };
        #[cfg(target_os = "linux")]
        provider
            .descriptors
            .as_ref()
            .unwrap()
            .send(
                aleph_sandbox_provider_ipc::workspace_fd::RecordKind::Workspace,
                id,
                &_workspace,
            )
            .unwrap();
        let timeout = if sequence == 4 {
            Duration::from_secs(3)
        } else {
            LIMIT
        };
        provider
            .send(SandboxRequest::ExecuteTerminal {
                id,
                root: root.clone(),
                identity,
                launch: TerminalLaunch::GitObjectType {
                    repository,
                    object_id_hex_len: 40,
                },
                timeout,
                expires_at: std::time::SystemTime::now() + timeout,
                max_output_bytes: 256,
            })
            .await;
        assert!(matches!(provider.event().await,SandboxEvent::Ready{id: job,..} if job == id));
        let SandboxEvent::TerminalState {
            id: job,
            mut binding,
            state:
                TerminalState::GitObjectType {
                    object_id_hex_len: 40,
                },
        } = provider.event().await
        else {
            panic!("missing terminal question")
        };
        assert_eq!(job, id);
        match sequence {
            1 => {
                for (input, expected) in [
                    (&oid[..3], None),
                    (&format!("{}\n", &oid[3..]), Some("blob\n")),
                    (&format!("{}\n", "0".repeat(40)), Some("missing\n")),
                ] {
                    provider
                        .send(SandboxRequest::TerminalWrite {
                            id,
                            binding,
                            frame: TerminalFrame::parse(input).unwrap(),
                        })
                        .await;
                    if let Some(expected) = expected {
                        let SandboxEvent::Output {
                            id: job,
                            stream: OutputStream::Stdout,
                            chunk,
                        } = provider.event().await
                        else {
                            panic!("missing terminal output")
                        };
                        assert_eq!(job, id);
                        assert_eq!(chunk.into_bytes(), expected.as_bytes());
                        provider
                            .send(SandboxRequest::OutputCredit {
                                id,
                                stream: OutputStream::Stdout,
                            })
                            .await;
                    }
                    let SandboxEvent::TerminalState {
                        id: job,
                        binding: next,
                        ..
                    } = provider.event().await
                    else {
                        panic!("missing next question")
                    };
                    assert_eq!(job, id);
                    assert_eq!(next.consumer, binding.consumer);
                    assert_eq!(next.sequence, binding.sequence + 1);
                    binding = next;
                }
                provider.send(SandboxRequest::Cancel { id }).await;
            }
            2 => {
                provider
                    .send(SandboxRequest::TerminalInterrupt { id, binding })
                    .await
            }
            3 => {
                binding.sequence += 1;
                provider
                    .send(SandboxRequest::TerminalWrite {
                        id,
                        binding,
                        frame: TerminalFrame::parse(&format!("{oid}\n")).unwrap(),
                    })
                    .await;
            }
            _ => {} // Leave the last question pending until its deadline.
        }
        loop {
            match provider.event().await {
                SandboxEvent::OutputEof { id: job, .. } if job == id => {}
                SandboxEvent::Finished {
                    id: job,
                    completion,
                } if job == id => {
                    assert!(completion.spawned && completion.reaped, "{completion:?}");
                    if sequence == 4 {
                        assert!(matches!(
                            completion.error,
                            Some(ExecutionFailure::Timeout { .. })
                        ));
                    }
                    break;
                }
                event => panic!("unexpected terminal event {event:?}"),
            }
        }
    }
    provider.stop().await;
}
