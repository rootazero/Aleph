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
        let mut child = Command::new(companion)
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

    async fn stop(mut self) {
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
        let status = tokio::time::timeout(WAIT, self.child.wait())
            .await
            .unwrap()
            .unwrap();
        assert!(status.success(), "provider exit: {status}");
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

#[test]
fn terminal_fixture_entry() {
    match std::env::var("ALEPH_TASK3_FIXTURE").as_deref() {
        Ok("input") => input_fixture(),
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
        assert!(!status.success(), "provider should surface the hard kill");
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
    let identities = start_jobs(&mut provider, &jobs, false).await;
    assert!(identities
        .iter()
        .all(|identity| caller_job.contains(identity)));
    // Keep the caller Job open. Only the provider's own Job handle closes here.
    provider.child.kill().await.unwrap();
    identities.iter().for_each(jobs::Identity::assert_reaped);
    drop(caller_job);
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

fn input_fixture() {
    use std::io::{Read, Write};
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
