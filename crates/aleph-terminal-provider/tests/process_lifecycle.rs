#[path = "support/jobs.rs"]
mod jobs;

use std::time::Duration;

use aleph_protocol::capability::PtySpawnParams;
use aleph_protocol::terminal_provider::{
    Generation, HostFrame, ProviderFailure, ProviderFrame, ProviderRequest, RequestId,
    TerminalSpawn, TERMINAL_PROVIDER_PROTOCOL,
};
use aleph_terminal_provider_ipc::{read_frame, write_frame};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

const WAIT: Duration = Duration::from_secs(10);

struct Provider {
    child: Child,
    input: Option<ChildStdin>,
    output: ChildStdout,
    generation: Generation,
}

impl Provider {
    async fn start(generation: Generation) -> Self {
        Self::start_with(generation, |_| {}).await
    }

    async fn start_with(generation: Generation, before_hello: impl FnOnce(&Child)) -> Self {
        Self::start_configured(generation, |_| {}, before_hello).await
    }

    async fn start_configured(
        generation: Generation,
        configure: impl FnOnce(&mut Command),
        before_hello: impl FnOnce(&Child),
    ) -> Self {
        use std::process::Stdio;
        let companion = std::path::PathBuf::from(env!("CARGO_BIN_EXE_aleph-terminal-provider"));
        let companion = if companion.is_file() {
            companion
        } else {
            std::env::current_exe().unwrap().with_file_name(format!(
                "aleph-terminal-provider{}",
                std::env::consts::EXE_SUFFIX
            ))
        };
        let mut command = Command::new(companion);
        configure(&mut command);
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(cfg!(windows))
            .env("ALEPH_TASK3_PARENT_ONLY", "provider-only synthetic value")
            .spawn()
            .expect("launch compiled provider");
        before_hello(&child);
        let mut provider = Self {
            input: child.stdin.take(),
            output: child.stdout.take().unwrap(),
            child,
            generation,
        };
        let nonce = [7; 16];
        provider
            .send(HostFrame::Hello {
                protocol: TERMINAL_PROVIDER_PROTOCOL,
                generation,
                nonce,
            })
            .await;
        assert!(
            matches!(provider.next().await, ProviderFrame::Hello { generation: actual, nonce: actual_nonce, .. } if generation == actual && nonce == actual_nonce)
        );
        provider
    }

    async fn send(&mut self, frame: HostFrame) {
        write_frame(self.input.as_mut().unwrap(), &frame)
            .await
            .expect("write to provider pipe");
    }

    async fn next(&mut self) -> ProviderFrame {
        tokio::time::timeout(WAIT, read_frame(&mut self.output))
            .await
            .expect("compiled provider did not respond before deadline")
            .expect("read from provider pipe")
            .expect("provider closed before response")
    }

    async fn request(
        &mut self,
        generation: Generation,
        id: u64,
        request: ProviderRequest,
    ) -> Result<aleph_protocol::terminal_provider::ProviderReply, ProviderFailure> {
        let expected_generation = generation;
        self.send(HostFrame::Request {
            generation,
            id: RequestId(id),
            request,
        })
        .await;
        loop {
            if let ProviderFrame::Response {
                generation,
                id: actual,
                result,
            } = self.next().await
            {
                assert_eq!(generation, expected_generation);
                assert_eq!(actual, RequestId(id));
                return result;
            }
        }
    }

    async fn stop_receipt(&mut self) {
        self.send(HostFrame::Stop {
            generation: self.generation,
        })
        .await;
        loop {
            if let ProviderFrame::Stopped { generation } = self.next().await {
                assert_eq!(generation, self.generation);
                break;
            }
        }
    }

    async fn wait_success(&mut self) {
        let status = tokio::time::timeout(WAIT, self.child.wait())
            .await
            .unwrap()
            .unwrap();
        assert!(status.success(), "provider exit: {status}");
    }
    async fn stop(mut self) {
        self.stop_receipt().await;
        self.wait_success().await;
    }
}

fn spawn(id: &str, params: PtySpawnParams) -> ProviderRequest {
    ProviderRequest::Spawn(TerminalSpawn {
        session_id: id.into(),
        params,
        scrollback_lines: 50,
    })
}

#[tokio::test]
async fn provider_launch_ignores_unknown_generation() {
    let mut provider = Provider::start(Generation(41)).await;
    let reply = provider
        .request(Generation(40), 1, spawn("stale", PtySpawnParams::default()))
        .await;
    assert!(matches!(
        reply,
        Err(ProviderFailure::StaleGeneration {
            expected: Generation(41),
            received: Generation(40)
        })
    ));
    let reply = provider
        .request(
            Generation(41),
            2,
            ProviderRequest::Snapshot {
                session_id: "stale".into(),
            },
        )
        .await;
    assert!(matches!(reply, Err(ProviderFailure::UnknownSession { .. })));
    provider.stop().await;
}

#[tokio::test]
async fn compiled_provider_spawns_default_shell() {
    let mut provider = Provider::start(Generation(72)).await;
    let reply = provider
        .request(
            Generation(72),
            1,
            spawn("default", PtySpawnParams::default()),
        )
        .await
        .unwrap();
    let aleph_protocol::terminal_provider::ProviderReply::Spawn { terminal, pid } = reply else {
        panic!("unexpected reply: {reply:?}")
    };
    assert!(!terminal.shell.is_empty());
    assert_eq!((terminal.rows, terminal.cols), (24, 80));
    assert!(pid.is_some_and(|pid| pid > 0));
    provider.stop().await;
}

#[cfg(unix)]
#[tokio::test]
async fn compiled_provider_tries_absolute_shells_after_inherited_cwd_is_removed() {
    use std::os::unix::fs::symlink;

    use aleph_protocol::terminal_provider::ProviderReply;

    let install = tempfile::tempdir().unwrap();
    let absolute_bin = install.path().canonicalize().unwrap();
    symlink("/bin/sh", absolute_bin.join("cwd-regression-sh")).unwrap();
    let path = format!("relative:{}", absolute_bin.display());
    let generation = Generation(184);
    let mut provider = Provider::start_configured(
        generation,
        |command| {
            let inherited_cwd = install.path().join("inherited");
            std::fs::create_dir(&inherited_cwd).unwrap();
            command
                .current_dir(inherited_cwd)
                .env_remove("HOME")
                .env("PATH", path)
                .env("SHELL", "./missing-shell");
        },
        |_| std::fs::remove_dir(install.path().join("inherited")).unwrap(),
    )
    .await;

    let reply = provider
        .request(
            generation,
            1,
            spawn(
                "absolute-path",
                PtySpawnParams {
                    command: Some("cwd-regression-sh".into()),
                    args: vec!["-c".into(), "exit 0".into()],
                    ..Default::default()
                },
            ),
        )
        .await
        .unwrap();
    assert!(
        matches!(reply, ProviderReply::Spawn { terminal, .. } if terminal.shell == "cwd-regression-sh")
    );

    let reply = provider
        .request(
            generation,
            2,
            spawn("login-fallback", PtySpawnParams::default()),
        )
        .await
        .unwrap();
    assert!(
        matches!(reply, ProviderReply::Spawn { terminal, .. } if terminal.shell.starts_with('/'))
    );
    provider.stop().await;
}

#[cfg(unix)]
#[tokio::test]
async fn compiled_provider_preserves_absolute_explicit_argv0_for_relative_and_inherited_cwd() {
    use std::os::unix::fs::{symlink, PermissionsExt};

    use aleph_protocol::terminal_provider::{ProviderEvent, ProviderReply};
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let bin = base.join("child/bin");
    std::fs::create_dir_all(&bin).unwrap();
    let shell = bin.join("probe");
    symlink("/bin/bash", &shell).unwrap();
    let script = bin.join("script");
    std::fs::write(
        &script,
        "#!/bin/sh
printf '%s' \"$0\" > argv0
",
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let generation = Generation(183);
    let mut provider = Provider::start_configured(
        generation,
        |command| {
            command.current_dir(&base).env_remove("HOME");
        },
        |_| {},
    )
    .await;
    for (id, cwd, command, executable, args, marker) in [
        (1, Some("child"), "bin/probe", &shell, true, "child/argv0"),
        (2, None, "child/bin/probe", &shell, true, "argv0"),
        (
            3,
            Some("child"),
            "bin/script",
            &script,
            false,
            "child/argv0",
        ),
        (4, None, "child/bin/script", &script, false, "argv0"),
    ] {
        let args = if args {
            vec!["-c".into(), "printf '%s' \"$0\" > argv0".into()]
        } else {
            Vec::new()
        };
        let name = format!("argv0-{id}");
        let reply = provider
            .request(
                generation,
                id,
                spawn(
                    &name,
                    PtySpawnParams {
                        cwd: cwd.map(str::to_owned),
                        command: Some(command.to_owned()),
                        args,
                        ..Default::default()
                    },
                ),
            )
            .await
            .unwrap();
        let ProviderReply::Spawn {
            terminal,
            pid: Some(pid),
        } = reply
        else {
            panic!("unexpected Spawn reply: {reply:?}");
        };
        assert_eq!(terminal.shell, command);
        loop {
            if let ProviderFrame::Event {
                session_id,
                event: ProviderEvent::Exit { exit_code, .. },
                ..
            } = provider.next().await
            {
                if session_id == name {
                    assert_eq!(exit_code, Some(0));
                    break;
                }
            }
        }
        let argv0 = std::fs::read_to_string(base.join(marker)).unwrap();
        assert_eq!(argv0, executable.to_str().unwrap());
        eprintln!("explicit argv0 receipt cwd={cwd:?} label={command} pid={pid} argv0={argv0}");
    }
    provider.stop().await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn pidfd_unavailable_keeps_user_code_behind_the_launch_gate() {
    let generation = Generation(73);
    let jobs = jobs::Jobs::new();
    let mut provider = Provider::start_configured(
        generation,
        |command| unsafe {
            command.pre_exec(|| {
                // Make new kernels behave like kernels without either pidfd syscall.
                let mut filter = [
                    libc::sock_filter {
                        code: 0x20,
                        jt: 0,
                        jf: 0,
                        k: 0,
                    },
                    libc::sock_filter {
                        code: 0x15,
                        jt: 1,
                        jf: 0,
                        k: libc::SYS_pidfd_open as u32,
                    },
                    libc::sock_filter {
                        code: 0x15,
                        jt: 0,
                        jf: 1,
                        k: libc::SYS_pidfd_send_signal as u32,
                    },
                    libc::sock_filter {
                        code: 0x06,
                        jt: 0,
                        jf: 0,
                        k: 0x0005_0000 | libc::ENOSYS as u32,
                    },
                    libc::sock_filter {
                        code: 0x06,
                        jt: 0,
                        jf: 0,
                        k: 0x7fff_0000,
                    },
                ];
                let program = libc::sock_fprog {
                    len: filter.len() as u16,
                    filter: filter.as_mut_ptr(),
                };
                if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) < 0
                    || libc::prctl(libc::PR_SET_SECCOMP, libc::SECCOMP_MODE_FILTER, &program) < 0
                {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        },
        |_| {},
    )
    .await;
    let reply = provider
        .request(generation, 1, spawn("unavailable", jobs.params(false)))
        .await;
    if reply.is_ok() {
        let identities = jobs.identities(false).await;
        provider.stop().await;
        identities.iter().for_each(jobs::Identity::assert_reaped);
        panic!("a shell and its jobs ran with identity-bound signaling unavailable");
    }
    assert!(
        matches!(reply, Err(ProviderFailure::NativeFailure { .. })),
        "{reply:?}"
    );
    jobs.assert_cold();
    jobs::assert_no_terminal_child(provider.child.id().unwrap());
    provider.stop().await;
}

#[test]
fn terminal_fixture_entry() {
    match std::env::var("ALEPH_TASK3_FIXTURE").as_deref() {
        Ok("input") => input_fixture(),
        #[cfg(unix)]
        Ok("query") => query_fixture(),
        #[cfg(unix)]
        Ok("blocked-query") => query_behind_pending_input(),
        Ok("styled-exit") => {
            use std::io::Write;
            let mut stdout = std::io::stdout().lock();
            writeln!(stdout, "\x1b[1;31mFINAL-STYLED\x1b[0m").unwrap();
            stdout.flush().unwrap();
            std::process::exit(23);
        }
        _ if std::env::var_os(jobs::FIXTURE_READY).is_some() => {
            std::thread::sleep(Duration::from_secs(180));
        }
        _ => {}
    }
}

async fn start_jobs(
    provider: &mut Provider,
    jobs: &jobs::Jobs,
    natural: bool,
) -> Vec<jobs::Identity> {
    let reply = provider
        .request(provider.generation, 1, spawn("jobs", jobs.params(natural)))
        .await
        .unwrap();
    let aleph_protocol::terminal_provider::ProviderReply::Spawn { pid, .. } = reply else {
        panic!("wrong Spawn reply")
    };
    let identities = jobs.identities(natural).await;
    assert_eq!(pid, Some(identities[0].pid));
    identities
}

#[tokio::test]
async fn stop_reaps_foreground_and_background_jobs() {
    let jobs = jobs::Jobs::new();
    let mut provider = Provider::start(Generation(10)).await;
    jobs.assert_cold();
    jobs::assert_no_terminal_child(provider.child.id().unwrap());
    let wrong = provider
        .request(Generation(9), 1, spawn("jobs", jobs.params(false)))
        .await;
    assert!(matches!(
        wrong,
        Err(ProviderFailure::StaleGeneration { .. })
    ));
    jobs.assert_cold();
    jobs::assert_no_terminal_child(provider.child.id().unwrap());
    let identities = start_jobs(&mut provider, &jobs, false).await;
    provider.stop().await;
    identities.iter().for_each(jobs::Identity::assert_reaped);
}

#[tokio::test]
async fn parent_eof_reaps_jobs() {
    let jobs = jobs::Jobs::new();
    let mut provider = Provider::start(Generation(11)).await;
    let identities = start_jobs(&mut provider, &jobs, false).await;
    let session_id = "jobs".to_owned();
    provider
        .request(
            provider.generation,
            2,
            ProviderRequest::Resize {
                session_id: session_id.clone(),
                rows: 600,
                cols: 100,
            },
        )
        .await
        .unwrap();
    let snapshot = ProviderRequest::Snapshot { session_id };
    provider
        .send(HostFrame::Request {
            generation: provider.generation,
            id: RequestId(3),
            request: snapshot.clone(),
        })
        .await;
    let payload = selected_snapshot_prefix(&mut provider.output).await;
    assert!(
        payload >= 16 * 1024,
        "the selected response must fill the unread stdout pipe"
    );
    for id in 4..=9 {
        provider
            .send(HostFrame::Request {
                generation: provider.generation,
                id: RequestId(id),
                request: snapshot.clone(),
            })
            .await;
    }
    eprintln!(
        "closing provider stdin with {payload} selected response bytes and six submitted requests"
    );
    provider.input.take();
    let status = tokio::time::timeout(WAIT, provider.child.wait())
        .await
        .expect("EOF cleanup was blocked by undrained replies")
        .unwrap();
    assert!(status.success(), "provider exit: {status}");
    identities.iter().for_each(jobs::Identity::assert_reaped);
}

#[tokio::test]
async fn terminal_shell_exit_waits_for_background_cleanup() {
    use aleph_protocol::terminal_provider::ProviderEvent;
    let jobs = jobs::Jobs::new();
    let mut provider = Provider::start(Generation(12)).await;
    let identities = start_jobs(&mut provider, &jobs, true).await;
    jobs.release_shell();
    loop {
        if let ProviderFrame::Event {
            session_id,
            event: ProviderEvent::Exit { exit_code, .. },
            ..
        } = provider.next().await
        {
            assert_eq!(session_id, "jobs");
            assert_eq!(exit_code, Some(23));
            break;
        }
    }
    identities.iter().for_each(jobs::Identity::assert_reaped);
    provider.stop().await;
}

#[tokio::test]
async fn provider_death_reaps_jobs() {
    let jobs = jobs::Jobs::new();
    let mut provider = Provider::start(Generation(13)).await;
    let identities = start_jobs(&mut provider, &jobs, false).await;
    #[cfg(windows)]
    provider.child.kill().await.unwrap();
    #[cfg(unix)]
    {
        let pid = jobs::execution_pid(provider.child.id().unwrap());
        assert_eq!(unsafe { libc::kill(pid, libc::SIGKILL) }, 0);
        let status = tokio::time::timeout(WAIT, provider.child.wait())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            status.code(),
            Some(i32::from(
                aleph_protocol::terminal_provider::UNIX_GUARDIAN_RECLAIMED_EXECUTOR_CRASH
            )),
            "guardian should prove reclamation after the execution child is killed: {status}"
        );
    }
    identities.iter().for_each(jobs::Identity::assert_reaped);
}

#[cfg(windows)]
#[tokio::test]
async fn nested_job_contains_conpty_jobs_under_an_already_jobbed_provider() {
    let jobs = jobs::Jobs::new();
    let mut caller_job = None;
    let mut provider = Provider::start_with(Generation(14), |child| {
        caller_job = Some(jobs::CallerJob::assign(child.raw_handle().unwrap(), None));
    })
    .await;
    let caller_job = caller_job.unwrap();
    assert_eq!(caller_job.active_processes(), 1);
    let identities = start_jobs(&mut provider, &jobs, false).await;
    assert!(identities
        .iter()
        .all(|identity| caller_job.contains(identity)));
    assert!(caller_job.active_processes() > identities.len() as u32);
    // Keep the caller Job open. Only the provider's own Job handle closes here.
    provider.child.kill().await.unwrap();
    identities.iter().for_each(jobs::Identity::assert_reaped);
    tokio::time::timeout(WAIT, async {
        while caller_job.active_processes() != 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("caller Job must acknowledge every nested process left");
}

#[cfg(windows)]
#[tokio::test]
async fn incompatible_caller_job_fails_before_terminal_program_runs() {
    let jobs = jobs::Jobs::new();
    let mut caller_job = None;
    let mut provider = Provider::start_with(Generation(15), |child| {
        caller_job = Some(jobs::CallerJob::assign(
            child.raw_handle().unwrap(),
            Some(1),
        ));
    })
    .await;
    let failure = provider
        .request(Generation(15), 1, spawn("jobs", jobs.params(false)))
        .await;
    assert!(
        matches!(failure, Err(ProviderFailure::NativeFailure { .. })),
        "{failure:?}"
    );
    jobs.assert_cold();
    provider.stop().await;
    drop(caller_job);
}

fn use_raw_terminal_input() {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Console::{GetStdHandle, SetConsoleMode, STD_INPUT_HANDLE};
        assert_ne!(
            unsafe { SetConsoleMode(GetStdHandle(STD_INPUT_HANDLE), 0) },
            0
        );
    }
    #[cfg(unix)]
    {
        let mut mode: libc::termios = unsafe { std::mem::zeroed() };
        assert_eq!(unsafe { libc::tcgetattr(0, &mut mode) }, 0);
        unsafe { libc::cfmakeraw(&mut mode) };
        assert_eq!(unsafe { libc::tcsetattr(0, libc::TCSANOW, &mode) }, 0);
    }
}

#[cfg(unix)]
fn query_fixture() {
    use std::io::{Read, Write};
    use_raw_terminal_input();
    let mut output = std::io::stdout().lock();
    write!(output, "\x1b[4;9H\x1b[6n").unwrap();
    output.flush().unwrap();
    let mut reply = [0; 6];
    std::io::stdin().read_exact(&mut reply).unwrap();
    assert_eq!(&reply, b"\x1b[4;9R");
    write!(output, "\r\nCURSOR-REPLY-OK").unwrap();
    output.flush().unwrap();
    std::thread::sleep(Duration::from_secs(90));
}

#[cfg(unix)]
fn query_behind_pending_input() {
    use std::io::Write;
    use_raw_terminal_input();
    let mut output = std::io::stdout().lock();
    write!(output, "\r\nREADY-BLOCKED\r\n").unwrap();
    output.flush().unwrap();
    let release = std::env::var_os("ALEPH_TASK3_INPUT_GATE").unwrap();
    while !std::path::Path::new(&release).is_file() {
        std::thread::sleep(Duration::from_millis(10));
    }
    write!(output, "\r\nQUERY-WITH-INPUT-PENDING\x1b[6n").unwrap();
    output.flush().unwrap();
    std::thread::sleep(Duration::from_secs(90));
}

fn input_fixture() {
    use std::io::{Read, Write};
    use_raw_terminal_input();
    assert!(std::env::var_os("ALEPH_TASK3_PARENT_ONLY").is_none());
    let mut output = std::io::stdout().lock();
    for i in 0..20 {
        write!(output, "\r\nHIST-{i:02}").unwrap();
    }
    write!(
        output,
        "\r\nREADY-{}\r\n",
        std::env::var("ALEPH_TASK3_VALUE").unwrap()
    )
    .unwrap();
    output.flush().unwrap();
    if let Some(gate) = std::env::var_os("ALEPH_TASK3_INPUT_GATE") {
        let deadline = std::time::Instant::now() + WAIT;
        while !std::path::Path::new(&gate).exists() {
            assert!(
                std::time::Instant::now() < deadline,
                "input gate was never opened"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        let mut input = std::io::stdin().lock();
        let mut data = vec![0; 65_536];
        for index in 0..6 {
            input.read_exact(&mut data).unwrap();
            assert!(data.iter().all(|received| *received == b'a' + index));
        }
        write!(
            output,
            "
ORDERED-INPUT
"
        )
        .unwrap();
        output.flush().unwrap();
        std::thread::sleep(Duration::from_secs(90));
        return;
    }
    let mut input = std::io::stdin().lock();
    for (byte, len) in [(b'x', 65_536), (b'y', 49_152), (b'z', 16_384)] {
        let mut data = vec![0; len];
        input.read_exact(&mut data).unwrap();
        assert!(data.iter().all(|received| *received == byte));
        assert_native_size(11, 61);
        write!(output, "\r\nRECEIVED-{}-{}\r\n", byte as char, data.len()).unwrap();
        output.flush().unwrap();
    }
    std::thread::sleep(Duration::from_secs(90));
}

fn input_params(value: &str) -> PtySpawnParams {
    let mut params = PtySpawnParams {
        command: Some(
            std::env::current_exe()
                .unwrap()
                .to_string_lossy()
                .into_owned(),
        ),
        args: vec![
            "--exact".into(),
            "terminal_fixture_entry".into(),
            "--nocapture".into(),
        ],
        rows: 8,
        cols: 50,
        ..Default::default()
    };
    params
        .env
        .insert("ALEPH_TASK3_FIXTURE".into(), "input".into());
    params.env.insert("ALEPH_TASK3_VALUE".into(), value.into());
    params
}

async fn wait_screen(provider: &mut Provider, id: &str, text: &str) {
    use aleph_protocol::terminal_provider::ProviderEvent;
    tokio::time::timeout(WAIT, async {
        loop {
            if let ProviderFrame::Event {
                generation,
                session_id,
                event: ProviderEvent::Screen(screen),
            } = provider.next().await
            {
                assert_eq!(generation, provider.generation);
                if session_id == id
                    && screen.patch.rows.iter().any(|row| {
                        row.runs
                            .iter()
                            .map(|run| run.text.as_str())
                            .collect::<String>()
                            .contains(text)
                    })
                {
                    return;
                }
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("missing PTY screen text {text}"));
}

#[cfg(unix)]
#[tokio::test]
async fn real_pty_cursor_query_is_written_back() {
    let generation = Generation(74);
    let mut provider = Provider::start(generation).await;
    let mut params = input_params("CURSOR");
    params
        .env
        .insert("ALEPH_TASK3_FIXTURE".into(), "query".into());
    let reply = provider
        .request(generation, 1, spawn("query", params))
        .await
        .unwrap();
    let aleph_protocol::terminal_provider::ProviderReply::Spawn { pid: Some(pid), .. } = reply
    else {
        panic!("{reply:?}")
    };
    let identity = jobs::Identity::capture(pid);
    let observed = tokio::time::timeout(Duration::from_secs(2), async {
        use aleph_protocol::terminal_provider::ProviderEvent;
        loop {
            if let ProviderFrame::Event {
                session_id,
                event: ProviderEvent::Screen(screen),
                ..
            } = provider.next().await
            {
                if session_id == "query"
                    && screen
                        .patch
                        .rows
                        .iter()
                        .flat_map(|row| &row.runs)
                        .any(|run| run.text.contains("CURSOR-REPLY-OK"))
                {
                    return;
                }
            }
        }
    })
    .await;
    provider.stop().await;
    identity.assert_reaped();
    assert!(
        observed.is_ok(),
        "PTY program never received the CSI 6n response"
    );
}

#[tokio::test]
async fn final_styled_frame_precedes_exit() {
    use aleph_protocol::pty::PtyColor;
    use aleph_protocol::terminal_provider::ProviderEvent;
    let generation = Generation(75);
    let mut provider = Provider::start(generation).await;
    let mut params = input_params("STYLE");
    params
        .env
        .insert("ALEPH_TASK3_FIXTURE".into(), "styled-exit".into());
    provider
        .send(HostFrame::Request {
            generation,
            id: RequestId(1),
            request: spawn("styled", params),
        })
        .await;
    let mut styled = false;
    loop {
        match provider.next().await {
            ProviderFrame::Event {
                session_id,
                event: ProviderEvent::Screen(screen),
                ..
            } if session_id == "styled" => {
                styled |= screen
                    .patch
                    .rows
                    .iter()
                    .flat_map(|row| &row.runs)
                    .any(|run| {
                        run.text.contains("FINAL-STYLED")
                            && matches!(run.fg, PtyColor::Indexed(1 | 9))
                    });
            }
            ProviderFrame::Event {
                session_id,
                event: ProviderEvent::Exit { exit_code, screen },
                ..
            } if session_id == "styled" => {
                assert_eq!(exit_code, Some(23));
                assert!(screen.contains("FINAL-STYLED"), "{screen}");
                break;
            }
            _ => {}
        }
    }
    provider.stop().await;
    assert!(styled, "exit overtook the last styled screen frame");
}

#[cfg(unix)]
#[tokio::test]
async fn terminal_reader_eof_does_not_terminate_a_live_leader() {
    use aleph_protocol::terminal_provider::ProviderEvent;
    let dir = tempfile::tempdir().unwrap();
    let generation = Generation(76);
    let mut provider = Provider::start(generation).await;
    let params = PtySpawnParams {
        command: Some("/bin/sh".into()),
        args: vec![
            "-c".into(),
            "exec 0<&- 1>&- 2>&-; sleep 1; printf '%s' survived > marker; exit 23".into(),
        ],
        cwd: Some(dir.path().to_string_lossy().into_owned()),
        ..Default::default()
    };
    let reply = provider
        .request(generation, 1, spawn("eof", params))
        .await
        .unwrap();
    let aleph_protocol::terminal_provider::ProviderReply::Spawn { pid: Some(pid), .. } = reply
    else {
        panic!("{reply:?}")
    };
    let identity = jobs::Identity::capture(pid);
    let code = loop {
        if let ProviderFrame::Event {
            event: ProviderEvent::Exit { exit_code, .. },
            ..
        } = provider.next().await
        {
            break exit_code;
        }
    };
    provider.stop().await;
    identity.assert_reaped();
    assert_eq!(
        std::fs::read(dir.path().join("marker")).ok().as_deref(),
        Some(b"survived".as_slice()),
        "PTY EOF killed a still-running leader before its side effect"
    );
    assert_eq!(code, Some(23));
}

#[tokio::test]
async fn real_terminal_round_trips_max_input_screen_history_and_resize() {
    use aleph_protocol::terminal_provider::{ProviderReply, TerminalHistory};
    use base64::Engine as _;
    let generation = Generation(16);
    let mut provider = Provider::start(generation).await;
    assert!(matches!(
        provider
            .request(generation, 1, spawn("input", input_params("SYNTHETIC")))
            .await
            .unwrap(),
        ProviderReply::Spawn { .. }
    ));
    wait_screen(&mut provider, "input", "READY-SYNTHETIC").await;
    let history = provider
        .request(
            generation,
            2,
            ProviderRequest::History(TerminalHistory {
                session_id: "input".into(),
                before: None,
                limit: 30,
            }),
        )
        .await
        .unwrap();
    let ProviderReply::History(history) = history else {
        panic!("wrong History reply")
    };
    assert!(history
        .rows
        .iter()
        .any(|row| row.runs.iter().any(|run| run.text.contains("HIST-00"))));
    assert!(matches!(
        provider
            .request(
                generation,
                3,
                ProviderRequest::Resize {
                    session_id: "input".into(),
                    rows: 11,
                    cols: 61
                }
            )
            .await
            .unwrap(),
        ProviderReply::Resize
    ));
    let snapshot = provider
        .request(
            generation,
            4,
            ProviderRequest::Snapshot {
                session_id: "input".into(),
            },
        )
        .await
        .unwrap();
    assert!(matches!(snapshot, ProviderReply::Snapshot(s) if s.rows == 11 && s.cols == 61));
    let max = aleph_protocol::capability::MAX_PTY_INPUT_BYTES;
    let first = base64::engine::general_purpose::STANDARD.encode(vec![b'y'; 49_152]);
    assert_eq!(first.len(), max);
    let second = base64::engine::general_purpose::STANDARD.encode(vec![b'z'; max - 49_152]);
    let inputs = [
        (false, "x".repeat(max), "RECEIVED-x-65536"),
        (true, first, "RECEIVED-y-49152"),
        (true, second, "RECEIVED-z-16384"),
    ];
    for (offset, (base64, data, text)) in inputs.into_iter().enumerate() {
        assert!(matches!(
            provider
                .request(
                    generation,
                    5 + offset as u64,
                    ProviderRequest::Input {
                        session_id: "input".into(),
                        data,
                        base64
                    }
                )
                .await
                .unwrap(),
            ProviderReply::Input
        ));
        wait_screen(&mut provider, "input", text).await;
    }
    assert!(matches!(
        provider
            .request(
                generation,
                8,
                ProviderRequest::Close {
                    session_id: "input".into()
                }
            )
            .await
            .unwrap(),
        ProviderReply::Close { .. }
    ));
    provider.stop().await;
}

fn assert_native_size(rows: u16, cols: u16) {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Console::{
            GetConsoleScreenBufferInfo, GetStdHandle, CONSOLE_SCREEN_BUFFER_INFO, STD_OUTPUT_HANDLE,
        };
        let mut info = CONSOLE_SCREEN_BUFFER_INFO::default();
        assert_ne!(
            unsafe { GetConsoleScreenBufferInfo(GetStdHandle(STD_OUTPUT_HANDLE), &mut info) },
            0
        );
        let window = info.srWindow;
        assert_eq!(
            (
                window.Bottom - window.Top + 1,
                window.Right - window.Left + 1
            ),
            (rows as i16, cols as i16)
        );
    }
    #[cfg(unix)]
    {
        let mut size: libc::winsize = unsafe { std::mem::zeroed() };
        assert_eq!(unsafe { libc::ioctl(0, libc::TIOCGWINSZ, &mut size) }, 0);
        assert_eq!((size.ws_row, size.ws_col), (rows, cols));
    }
}

async fn selected_snapshot_prefix(output: &mut ChildStdout) -> u32 {
    use aleph_protocol::framing::{decode_header, DEFAULT_MAX_PAYLOAD_BYTES, HEADER_BYTES};
    use tokio::io::AsyncReadExt;
    const RESPONSE: &[u8] = b"{\"message\":{\"response\":";
    tokio::time::timeout(WAIT, async {
        loop {
            let mut header = [0; HEADER_BYTES];
            output.read_exact(&mut header).await.unwrap();
            let size = decode_header(header, DEFAULT_MAX_PAYLOAD_BYTES).unwrap();
            let mut prefix = [0; RESPONSE.len()];
            output.read_exact(&mut prefix).await.unwrap();
            if prefix == RESPONSE {
                return size;
            }
            let mut rest = vec![0; size as usize - prefix.len()];
            output.read_exact(&mut rest).await.unwrap();
        }
    })
    .await
    .expect("snapshot response never selected")
}

#[tokio::test]
async fn stop_settles_blocked_terminal_input_before_receipt() {
    use aleph_protocol::terminal_provider::ProviderReply;
    let dir = tempfile::tempdir().unwrap();
    let gate = dir.path().join("query");
    let generation = Generation(78);
    let mut params = input_params("BLOCKED");
    params.env.insert(
        "ALEPH_TASK3_INPUT_GATE".into(),
        gate.to_string_lossy().into_owned(),
    );
    #[cfg(unix)]
    params
        .env
        .insert("ALEPH_TASK3_FIXTURE".into(), "blocked-query".into());
    let mut provider = Provider::start(generation).await;
    let reply = provider
        .request(generation, 1, spawn("blocked", params))
        .await
        .unwrap();
    let ProviderReply::Spawn { pid: Some(pid), .. } = reply else {
        panic!("{reply:?}")
    };
    let identity = jobs::Identity::capture(pid);
    wait_screen(&mut provider, "blocked", "READY-BLOCKED").await;
    provider
        .request(generation, 2, spawn("other", PtySpawnParams::default()))
        .await
        .unwrap();
    for id in 3..=8 {
        provider
            .send(HostFrame::Request {
                generation,
                id: RequestId(id),
                request: ProviderRequest::Input {
                    session_id: "blocked".into(),
                    data: "x".repeat(65_536),
                    base64: false,
                },
            })
            .await;
    }
    provider
        .send(HostFrame::Request {
            generation,
            id: RequestId(9),
            request: ProviderRequest::Resize {
                session_id: "other".into(),
                rows: 12,
                cols: 50,
            },
        })
        .await;
    let mut inputs_completed = 0;
    loop {
        if let ProviderFrame::Response { id, result, .. } = provider.next().await {
            if id == RequestId(9) {
                assert!(matches!(result, Ok(ProviderReply::Resize)));
                break;
            }
            inputs_completed += 1;
        }
    }
    assert!(inputs_completed < 6, "PTY input must still be pending");
    #[cfg(unix)]
    {
        std::fs::write(&gate, []).unwrap();
        eprintln!("waiting for the query behind pending input");
        wait_screen(&mut provider, "blocked", "QUERY-WITH-INPUT-PENDING").await;
    }
    eprintln!("waiting for Stop with a pending terminal write");
    provider.stop_receipt().await;
    identity.assert_exited_now();
    provider.wait_success().await;
}

#[tokio::test]
async fn separate_sessions_overlap_while_mutations_stay_in_order() {
    use aleph_protocol::terminal_provider::ProviderReply;
    let gate = tempfile::tempdir().unwrap();
    let release = gate.path().join("release");
    let mut blocked = input_params("BLOCKED");
    blocked.env.insert(
        "ALEPH_TASK3_INPUT_GATE".into(),
        release.to_string_lossy().into(),
    );
    let generation = Generation(17);
    let mut provider = Provider::start(generation).await;
    provider
        .request(generation, 1, spawn("blocked", blocked))
        .await
        .unwrap();
    wait_screen(&mut provider, "blocked", "READY-BLOCKED").await;
    provider
        .request(generation, 2, spawn("other", input_params("OTHER")))
        .await
        .unwrap();
    wait_screen(&mut provider, "other", "READY-OTHER").await;
    for id in 3..=8 {
        let data = char::from(b'a' + (id - 3) as u8).to_string().repeat(65_536);
        provider
            .send(HostFrame::Request {
                generation,
                id: RequestId(id),
                request: ProviderRequest::Input {
                    session_id: "blocked".into(),
                    data,
                    base64: false,
                },
            })
            .await;
    }
    for (id, session_id) in [(9, "blocked"), (10, "other")] {
        provider
            .send(HostFrame::Request {
                generation,
                id: RequestId(id),
                request: ProviderRequest::Resize {
                    session_id: session_id.into(),
                    rows: 11,
                    cols: 61,
                },
            })
            .await;
    }
    let mut replies = Vec::new();
    while replies.len() < 8 {
        match provider.next().await {
            ProviderFrame::Response { id, result, .. } => {
                if id == RequestId(10) {
                    assert!(
                        !replies.contains(&RequestId(9)),
                        "operations on the blocked terminal finished before the independent resize"
                    );
                    assert!(matches!(result, Ok(ProviderReply::Resize)));
                    std::fs::write(&release, "go").unwrap();
                } else if id == RequestId(9) {
                    assert!(matches!(result, Ok(ProviderReply::Resize)));
                } else {
                    assert!(matches!(result, Ok(ProviderReply::Input)));
                }
                replies.push(id);
            }
            _ => continue,
        }
    }
    assert_eq!(
        replies
            .into_iter()
            .filter(|id| *id != RequestId(10))
            .map(|id| id.0)
            .collect::<Vec<_>>(),
        (3..=9).collect::<Vec<_>>()
    );
    tokio::time::timeout(WAIT, async {
        for id in 11.. {
            let snapshot = provider.request(generation, id, ProviderRequest::Snapshot { session_id: "blocked".into() }).await.unwrap();
            if matches!(snapshot, ProviderReply::Snapshot(snapshot) if snapshot.patch.rows.iter().any(|row| row.runs.iter().any(|run| run.text.contains("ORDERED-INPUT")))) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    }).await.expect("fixture did not verify byte order");
    provider.stop().await;
}

#[tokio::test]
async fn providers_keep_same_session_id_isolated_across_live_generations() {
    let (mut first, mut second) = tokio::join!(
        Provider::start(Generation(18)),
        Provider::start(Generation(19))
    );
    first
        .request(
            Generation(18),
            1,
            spawn("same-id", input_params("GEN-FIRST")),
        )
        .await
        .unwrap();
    second
        .request(
            Generation(19),
            1,
            spawn("same-id", input_params("GEN-SECOND")),
        )
        .await
        .unwrap();
    wait_screen(&mut first, "same-id", "READY-GEN-FIRST").await;
    wait_screen(&mut second, "same-id", "READY-GEN-SECOND").await;
    first.stop().await;
    let reply = second
        .request(
            Generation(19),
            2,
            ProviderRequest::Snapshot {
                session_id: "same-id".into(),
            },
        )
        .await
        .unwrap();
    assert!(
        matches!(reply, aleph_protocol::terminal_provider::ProviderReply::Snapshot(snapshot) if snapshot.patch.rows.iter().any(|row| row.runs.iter().any(|run| run.text.contains("READY-GEN-SECOND"))))
    );
    second.stop().await;
}

#[tokio::test]
async fn input_wire_rejects_one_base64_request_above_the_existing_limit() {
    use aleph_protocol::capability::{PtyOperation, MAX_PTY_INPUT_BYTES};
    use base64::Engine as _;
    let data = base64::engine::general_purpose::STANDARD.encode(vec![b'z'; MAX_PTY_INPUT_BYTES]);
    assert_eq!(data.len(), 87_384);
    assert!(PtyOperation::Input {
        data: data.clone(),
        base64: true
    }
    .validate()
    .is_err());
    let frame = HostFrame::Request {
        generation: Generation(20),
        id: RequestId(1),
        request: ProviderRequest::Input {
            session_id: "wire-limit".into(),
            data,
            base64: true,
        },
    };
    assert!(write_frame(&mut tokio::io::sink(), &frame).await.is_err());
}

#[cfg(unix)]
#[tokio::test]
async fn concurrent_terminal_starts_keep_independent_exit_receipts() {
    use aleph_protocol::terminal_provider::{ProviderEvent, ProviderReply};
    let generation = Generation(78);
    let dir = tempfile::tempdir().unwrap();
    let mut provider = Provider::start_configured(
        generation,
        |command| {
            command.env("SHELL", dir.path().join("missing"));
        },
        |_| {},
    )
    .await;
    for (id, session, code) in [(1, "first", 23), (2, "second", 24)] {
        provider
            .send(HostFrame::Request {
                generation,
                id: RequestId(id),
                request: spawn(
                    session,
                    PtySpawnParams {
                        command: Some("/bin/sh".into()),
                        args: vec!["-c".into(), format!("exit {code}")],
                        ..Default::default()
                    },
                ),
            })
            .await;
    }
    let mut starts = std::collections::BTreeSet::new();
    let mut exits = std::collections::BTreeMap::new();
    tokio::time::timeout(WAIT, async {
        while starts.len() < 2 || exits.len() < 2 {
            match provider.next().await {
                ProviderFrame::Response { id, result, .. } => {
                    let ProviderReply::Spawn { terminal, pid } = result.unwrap() else {
                        panic!("unexpected reply for {id:?}");
                    };
                    assert_eq!(terminal.shell, "/bin/sh");
                    assert!(pid.is_some_and(|pid| pid > 0));
                    assert!(starts.insert(id.0));
                }
                ProviderFrame::Event {
                    session_id,
                    event: ProviderEvent::Exit { exit_code, .. },
                    ..
                } => assert_eq!(exits.insert(session_id, exit_code), None),
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(starts, [1, 2].into());
    assert_eq!(
        exits,
        [("first".into(), Some(23)), ("second".into(), Some(24))].into()
    );
    provider.stop().await;
}

#[cfg(unix)]
#[tokio::test]
async fn default_command_uses_valid_shell_or_falls_back_to_account_login_shell() {
    use std::ffi::CStr;
    use std::os::unix::fs::symlink;
    use std::path::Path;
    let mut account = std::mem::MaybeUninit::<libc::passwd>::uninit();
    let mut result = std::ptr::null_mut();
    let mut buffer = [0; 16_384];
    let status = unsafe {
        libc::getpwuid_r(
            libc::getuid(),
            account.as_mut_ptr(),
            buffer.as_mut_ptr(),
            buffer.len(),
            &mut result,
        )
    };
    assert_eq!(status, 0);
    assert!(!result.is_null());
    let shell_path = unsafe { (*result).pw_shell };
    let shell = unsafe { CStr::from_ptr(shell_path) }.to_string_lossy();
    let expected = if Path::new(shell.as_ref()).is_file()
        && unsafe { libc::access(shell_path, libc::X_OK) } == 0
    {
        shell.as_ref()
    } else {
        "/bin/sh"
    };
    let dir = tempfile::tempdir().unwrap();
    let provider_cwd = dir.path().join("provider");
    let terminal_cwd = dir.path().join("terminal");
    std::fs::create_dir_all(provider_cwd.join("bin")).unwrap();
    std::fs::create_dir_all(terminal_cwd.join("bin")).unwrap();
    std::fs::create_dir_all(terminal_cwd.join("local")).unwrap();
    symlink("/bin/sh", provider_cwd.join("bin/sh")).unwrap();
    symlink("/bin/sh", terminal_cwd.join("local/sh")).unwrap();
    std::fs::write(terminal_cwd.join("bin/sh"), "Ordinary non-executable file").unwrap();
    let missing = dir.path().join("missing");
    let nonexecutable = terminal_cwd.join("bin/sh");
    for (candidate, path, expected) in [
        (None, "bin", expected),
        (Some(missing.as_path()), "bin", expected),
        (Some(nonexecutable.as_path()), "bin", expected),
        (Some(dir.path()), "bin", expected),
        (Some(Path::new("/bin/sh")), "bin", "/bin/sh"),
        (Some(Path::new("./local/sh")), "bin", "./local/sh"),
        (Some(Path::new("./bin/sh")), "bin", expected),
        (Some(Path::new("sh")), "bin:local", "sh"),
        (Some(Path::new("sh")), "bin", expected),
    ] {
        let generation = Generation(77);
        let mut provider = Provider::start_configured(
            generation,
            |command| {
                command.current_dir(&provider_cwd).env("PATH", path);
                match candidate {
                    Some(shell) => command.env("SHELL", shell),
                    None => command.env_remove("SHELL"),
                };
            },
            |_| {},
        )
        .await;
        let params = PtySpawnParams {
            cwd: Some(terminal_cwd.to_str().unwrap().into()),
            env: [
                ("PATH".into(), "local".into()),
                ("SHELL".into(), "missing".into()),
            ]
            .into(),
            ..Default::default()
        };
        let reply = provider
            .request(generation, 1, spawn("account", params))
            .await
            .unwrap();
        let aleph_protocol::terminal_provider::ProviderReply::Spawn { terminal, .. } = reply else {
            panic!("{reply:?}")
        };
        provider.stop().await;
        assert_eq!(terminal.shell, expected, "SHELL={candidate:?} PATH={path}");
    }
}
