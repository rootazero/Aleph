use std::collections::HashMap;
use std::io;
use std::sync::Arc;
use std::time::Duration;

use aleph_protocol::capability::{PtyOperation, MAX_PTY_DIMENSION};
use aleph_protocol::pty::{PtyHistoryRequest, PtySpawnResponse};
use aleph_protocol::terminal_provider::{
    Generation, HostFrame, ProviderFailure, ProviderOperation, ProviderReply, ProviderRequest,
    RequestId, TerminalSpawn, MAX_TERMINAL_PROVIDER_LABEL_BYTES, TERMINAL_PROVIDER_PROTOCOL,
};
use aleph_terminal_provider_ipc::{
    provider_connection, read_frame, ProviderOutputSender, RequestPermit, RequestReceiver,
    RequestSender, SessionOutput, MAX_IN_FLIGHT,
};
use base64::Engine;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinSet;

use crate::process::{dimensions, ExitEvidence, NativeError, Owner};
use crate::screen::Screen;
use crate::session::PtySession;

const OPERATIONS: &[ProviderOperation] = &[
    ProviderOperation::Spawn,
    ProviderOperation::Input,
    ProviderOperation::Resize,
    ProviderOperation::Snapshot,
    ProviderOperation::History,
    ProviderOperation::Close,
];
const REVISION: &str = match option_env!("ALEPH_TERMINAL_PROVIDER_REVISION") {
    Some(revision) => revision,
    None => env!("CARGO_PKG_VERSION"),
};

#[derive(Debug, thiserror::Error)]
pub enum RunError {
    #[error("terminal provider transport: {0}")]
    Transport(#[from] io::Error),
    #[error("expected terminal provider hello")]
    ExpectedHello,
    #[error("terminal provider protocol {received} is unsupported, expected {expected}")]
    WrongProtocol { expected: u16, received: u16 },
    #[error("terminal provider worker: {0}")]
    Worker(#[from] tokio::task::JoinError),
    #[error("terminal provider cleanup: {0}")]
    Cleanup(String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Shutdown {
    Running,
    Stop,
    Disconnected,
}

type Operation = (ProviderRequest, RequestPermit);
type Routed = (Generation, Operation);
type Outcome = Result<ProviderReply, ProviderFailure>;
type JobResult = (Option<String>, Result<(), RunError>);

pub async fn run<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    input: R,
    output: W,
) -> Result<(), RunError> {
    run_connection(input, output, || Ok(Owner::local())).await
}

#[cfg(unix)]
pub async fn run_stdio() -> Result<(), RunError> {
    let owner = tokio::task::spawn_blocking(Owner::standalone).await??;
    run_connection(tokio::io::stdin(), tokio::io::stdout(), || Ok(owner)).await
}

async fn run_connection<R, W, F>(
    mut input: R,
    mut output: W,
    owner_factory: F,
) -> Result<(), RunError>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
    F: FnOnce() -> io::Result<Owner> + Send + 'static,
{
    let Some(hello) = read_frame(&mut input).await? else {
        return Ok(());
    };
    let HostFrame::Hello {
        protocol,
        generation,
        nonce,
    } = hello
    else {
        return Err(RunError::ExpectedHello);
    };
    if protocol != TERMINAL_PROVIDER_PROTOCOL {
        return Err(RunError::WrongProtocol {
            expected: TERMINAL_PROVIDER_PROTOCOL,
            received: protocol,
        });
    }
    let (requests, worker, sender, mut writer) = provider_connection();
    sender
        .send_hello(protocol, generation, nonce, REVISION, OPERATIONS)
        .await?;
    let (shutdown, state) = watch::channel(Shutdown::Running);
    let (routed, incoming) = mpsc::channel(MAX_IN_FLIGHT);
    let workers = tokio::spawn(dispatch(
        incoming,
        sender,
        generation,
        state,
        shutdown.clone(),
        owner_factory,
    ));
    let connection = {
        let mut connection_state = shutdown.subscribe();
        let read = read_requests(&mut input, generation, requests, worker, routed, &shutdown);
        let write = async {
            while writer.write_next(&mut output).await? {}
            Ok(())
        };
        tokio::pin!(read, write);
        tokio::select! {
            result = &mut read => result,
            result = &mut write => result,
            _ = connection_state.wait_for(|state| *state == Shutdown::Disconnected) => Ok(()),
        }
    };
    // Drop the framing writer before joining. This releases even a selected
    // reply's credits when the peer has closed stdin but isn't draining stdout.
    shutdown.send_replace(Shutdown::Disconnected);
    drop(writer);
    workers.await??;
    connection
}

async fn read_requests(
    input: &mut (impl AsyncRead + Unpin),
    generation: Generation,
    requests: RequestSender<HostFrame>,
    mut worker: RequestReceiver<HostFrame>,
    routed: mpsc::Sender<Routed>,
    shutdown: &watch::Sender<Shutdown>,
) -> Result<(), RunError> {
    let mut latest = None;
    while let Some(frame) = read_frame(input).await? {
        match frame {
            HostFrame::Request {
                generation: request_generation,
                id,
                ..
            } if *shutdown.borrow() == Shutdown::Running => {
                // Core allocates request IDs in submission order. A repeated
                // ID is a protocol error, even after its first reply was delivered.
                if request_generation == generation {
                    if latest.is_some_and(|last: RequestId| last.0 >= id.0) {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "terminal request IDs must increase",
                        )
                        .into());
                    }
                    latest = Some(id);
                }
                requests.try_reserve()?.enqueue(frame)?;
                let admitted = worker.recv().await.expect("request was just queued");
                if routed
                    .try_send((request_generation, admitted.into_provider_request()?))
                    .is_err()
                {
                    return Err(io::Error::new(
                        io::ErrorKind::BrokenPipe,
                        "terminal request router closed",
                    )
                    .into());
                }
            }
            HostFrame::Request { .. } => {}
            HostFrame::Stop {
                generation: requested,
            } if requested == generation => {
                shutdown.send_if_modified(|state| {
                    if *state != Shutdown::Running {
                        return false;
                    }
                    *state = Shutdown::Stop;
                    true
                });
            }
            HostFrame::Stop { .. } => {}
            HostFrame::Hello { .. } => return Err(RunError::ExpectedHello),
        }
    }
    Ok(())
}

async fn dispatch<F>(
    mut requests: mpsc::Receiver<Routed>,
    output: ProviderOutputSender,
    generation: Generation,
    mut shutdown: watch::Receiver<Shutdown>,
    control: watch::Sender<Shutdown>,
    owner_factory: F,
) -> Result<(), RunError>
where
    F: FnOnce() -> io::Result<Owner> + Send + 'static,
{
    let mut owner_factory = Some(owner_factory);
    let mut owner = None;
    let mut sessions = HashMap::new();
    let mut jobs = JoinSet::<JobResult>::new();
    let mut failure = None;
    loop {
        tokio::select! {
            biased;
            _ = stopping(&mut shutdown) => break,
            Some(result) = jobs.join_next() => {
                if let Err(error) = finish_job(result, &mut sessions) {
                    control.send_replace(Shutdown::Disconnected);
                    failure = Some(error);
                    break;
                }
            }
            Some((received, (request, permit))) = requests.recv() => {
                let reject = if received != generation {
                    Some(ProviderFailure::StaleGeneration { expected: generation, received })
                } else if session_id(&request).is_empty() {
                    Some(invalid("terminal session ID is empty"))
                } else { None };
                if let Some(error) = reject {
                    queue_reply(&mut jobs, output.clone(), shutdown.clone(), permit, Err(error));
                    continue;
                }
                match request {
                    ProviderRequest::Spawn(spawn) => {
                        let id = spawn.session_id.clone();
                        let (rows, cols) = dimensions(spawn.params.rows, spawn.params.cols);
                        if rows > MAX_PTY_DIMENSION || cols > MAX_PTY_DIMENSION || sessions.contains_key(&id) {
                            queue_reply(&mut jobs, output.clone(), shutdown.clone(), permit, Err(invalid("invalid terminal dimensions or duplicate session ID")));
                            continue;
                        }
                        if owner.is_none() {
                            let launch = owner_factory.take().expect("initialize owner once");
                            let result = match tokio::task::spawn_blocking(launch).await {
                                Ok(result) => result,
                                Err(error) => {
                                    control.send_replace(Shutdown::Disconnected);
                                    failure = Some(error.into());
                                    break;
                                }
                            };
                            owner = Some(result.map_err(|error| error.to_string()));
                        }
                        let session_owner = match owner.as_ref().unwrap() {
                            Ok(owner) => owner.clone(),
                            Err(error) => {
                                queue_reply(&mut jobs, output.clone(), shutdown.clone(), permit, Err(native(error)));
                                continue;
                            }
                        };
                        let (send, queue) = mpsc::channel(MAX_IN_FLIGHT);
                        let session_output = match output.session(generation, id.clone()) {
                            Ok(session_output) => session_output,
                            Err(error) => {
                                control.send_replace(Shutdown::Disconnected);
                                failure = Some(error.into());
                                break;
                            }
                        };
                        sessions.insert(id.clone(), send);
                        let output = output.clone();
                        let state = shutdown.clone();
                        jobs.spawn(async move {
                            let result = run_session(spawn, permit, session_owner, output, session_output, queue, state).await;
                            (Some(id), result)
                        });
                    }
                    request => {
                        let session_id = session_id(&request).to_owned();
                        match sessions.get(&session_id) {
                            Some(session) => {
                                if let Err(error) = session.try_send((request, permit)) {
                                    let (_, permit) = error.into_inner();
                                    queue_reply(&mut jobs, output.clone(), shutdown.clone(), permit, Err(ProviderFailure::UnknownSession { session_id }));
                                }
                            }
                            None => queue_reply(&mut jobs, output.clone(), shutdown.clone(), permit, Err(ProviderFailure::UnknownSession { session_id })),
                        }
                    }
                }
            }
        }
    }
    requests.close();
    drop(requests);
    sessions.clear();
    while let Some(result) = jobs.join_next().await {
        if let Err(error) = finish_job(result, &mut sessions) {
            control.send_replace(Shutdown::Disconnected);
            failure.get_or_insert(error);
        }
    }
    #[cfg(unix)]
    if let Some(Ok(owner)) = owner {
        match tokio::task::spawn_blocking(move || owner.retry_residuals()).await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                failure.get_or_insert_with(|| RunError::Cleanup(error.to_string()));
            }
            Err(error) => {
                failure.get_or_insert(error.into());
            }
        }
    }
    if let Some(error) = failure {
        return Err(error);
    }
    if *shutdown.borrow() == Shutdown::Stop {
        output.send_stopped(generation).await?;
    }
    Ok(())
}

fn finish_job(
    result: Result<JobResult, tokio::task::JoinError>,
    sessions: &mut HashMap<String, mpsc::Sender<Operation>>,
) -> Result<(), RunError> {
    let (id, result) = result?;
    if let Some(id) = id {
        sessions.remove(&id);
    }
    result
}

fn queue_reply(
    jobs: &mut JoinSet<JobResult>,
    output: ProviderOutputSender,
    mut shutdown: watch::Receiver<Shutdown>,
    permit: RequestPermit,
    result: Outcome,
) {
    jobs.spawn(async move {
        let outcome = tokio::select! {
            biased;
            _ = stopping(&mut shutdown) => Ok(()),
            response = output.reserve_response(permit) => response.and_then(|response| response.send_response(result)),
        };
        (None, outcome.map_err(RunError::from))
    });
}

async fn run_session(
    spawn: TerminalSpawn,
    permit: RequestPermit,
    owner: Owner,
    output: ProviderOutputSender,
    events: SessionOutput,
    mut operations: mpsc::Receiver<Operation>,
    mut shutdown: watch::Receiver<Shutdown>,
) -> Result<(), RunError> {
    let (rows, cols) = dimensions(spawn.params.rows, spawn.params.cols);
    let id = spawn.session_id.clone();
    let session = tokio::task::spawn_blocking(move || {
        PtySession::spawn_with_owner(&spawn, Arc::new(|_, _| {}), &owner)
    })
    .await?;
    let session = match session {
        Ok(session) => session,
        Err(error @ NativeError::Cleanup(_)) => return Err(RunError::Cleanup(error.to_string())),
        Err(error) => {
            tokio::select! {
                biased;
                _ = stopping(&mut shutdown) => {},
                response = output.reserve_response(permit) => response?.send_response(Err(native_failure(error)))?,
            }
            return reject_unserved(&id, &output, &mut operations, &mut shutdown).await;
        }
    };
    let reply = ProviderReply::Spawn {
        terminal: PtySpawnResponse {
            session_id: session.id.clone(),
            shell: session.shell.clone(),
            seq: 0,
            rows,
            cols,
        },
        pid: session.shell_pid(),
    };
    let published = tokio::select! {
        biased;
        _ = stopping(&mut shutdown) => Ok(false),
        error = cleanup_failed(&session) => Err(error),
        response = output.reserve_response(permit) => response.and_then(|response| response.send_response(Ok(reply))).map(|()| true).map_err(RunError::from),
    };
    if !matches!(published, Ok(true)) {
        stop_session(&session).await?;
        return published.map(|_| ());
    }
    let outcome = {
        let screens = async {
            let mut ticks = tokio::time::interval(Duration::from_millis(25));
            ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                ticks.tick().await;
                if events
                    .publish_screen(|| session.feed_and_take_frame())
                    .await
                    .is_err()
                {
                    break;
                }
            }
            std::future::pending::<()>().await;
        };
        let commands = serve_session(&session, &output, &mut operations, &mut shutdown);
        tokio::pin!(screens, commands);
        tokio::select! {
            result = &mut commands => result,
            () = &mut screens => unreachable!("screen loop does not settle the session"),
        }
    };
    match outcome {
        Ok(Some(evidence)) => {
            let final_events = async {
                events
                    .publish_screen(|| Some(session.final_screen()))
                    .await?;
                events.flush_screen().await?;
                events
                    .send_exit(evidence.exit_code, || {
                        session.with_screen(Screen::visible_text)
                    })
                    .await
            };
            tokio::select! {
                _ = stopping(&mut shutdown) => {},
                result = final_events => result?,
            }
            reject_unserved(&session.id, &output, &mut operations, &mut shutdown).await
        }
        Ok(None) => reject_unserved(&session.id, &output, &mut operations, &mut shutdown).await,
        Err(error) => {
            let cleanup = stop_session(&session).await;
            cleanup.and(Err(error))
        }
    }
}

async fn serve_session(
    session: &Arc<PtySession>,
    output: &ProviderOutputSender,
    operations: &mut mpsc::Receiver<Operation>,
    shutdown: &mut watch::Receiver<Shutdown>,
) -> Result<Option<ExitEvidence>, RunError> {
    loop {
        let (request, permit) = tokio::select! {
            biased;
            _ = stopping(shutdown) => return stop_session(session).await.map(|()| None),
            exit = session.wait_for_exit() => {
                let evidence = exit.map_err(RunError::Cleanup)?;
                return Ok(Some(evidence));
            }
            operation = operations.recv() => match operation {
                Some(operation) => operation,
                None => return stop_session(session).await.map(|()| None),
            },
        };
        let response = tokio::select! {
            biased;
            _ = stopping(shutdown) => return stop_session(session).await.map(|()| None),
            error = cleanup_failed(session) => return Err(error),
            response = output.reserve_response(permit) => response?,
        };
        if matches!(request, ProviderRequest::Close { .. }) {
            stop_session(session).await?;
            response.send_response(Ok(ProviderReply::Close {
                screen: session.with_screen(Screen::visible_text),
            }))?;
            return Ok(None);
        }
        let result = {
            let terminal = Arc::clone(session);
            let mut work = tokio::task::spawn_blocking(move || operate(&terminal, request));
            tokio::select! {
                biased;
                _ = stopping(shutdown) => {
                    let cleanup = stop_session(session).await;
                    let joined = work.await.map(|_| None).map_err(RunError::from);
                    return cleanup.and(joined);
                }
                error = cleanup_failed(session) => {
                    let joined = work.await.map_err(RunError::from);
                    return joined.and(Err(error));
                }
                result = &mut work => result?,
            }
        };
        response.send_response(result)?;
    }
}

async fn reject_unserved(
    id: &str,
    output: &ProviderOutputSender,
    operations: &mut mpsc::Receiver<Operation>,
    shutdown: &mut watch::Receiver<Shutdown>,
) -> Result<(), RunError> {
    operations.close();
    while let Some((_, permit)) = operations.recv().await {
        tokio::select! {
            biased;
            _ = stopping(shutdown) => return Ok(()),
            response = output.reserve_response(permit) => response?.send_response(Err(ProviderFailure::UnknownSession { session_id: id.into() }))?,
        }
    }
    Ok(())
}

async fn stop_session(session: &Arc<PtySession>) -> Result<(), RunError> {
    let terminal = Arc::clone(session);
    let requested = tokio::task::spawn_blocking(move || terminal.request_stop())
        .await
        .map_err(RunError::from)
        .and_then(|result| result.map_err(|error| RunError::Cleanup(error.to_string())));
    let settled = session.wait_for_exit().await.map_err(RunError::Cleanup);
    requested.map(|_| ()).and(settled.map(|_| ()))
}

async fn cleanup_failed(session: &PtySession) -> RunError {
    match session.wait_for_exit().await {
        Ok(_) => std::future::pending().await,
        Err(error) => RunError::Cleanup(error),
    }
}

async fn stopping(shutdown: &mut watch::Receiver<Shutdown>) {
    let _ = shutdown.wait_for(|state| *state != Shutdown::Running).await;
}

fn operate(session: &PtySession, request: ProviderRequest) -> Outcome {
    match request {
        ProviderRequest::Spawn(_) => unreachable!("spawn creates a worker"),
        ProviderRequest::Input { data, base64, .. } => {
            let data = if base64 {
                base64::engine::general_purpose::STANDARD
                    .decode(data)
                    .map_err(|_| invalid("invalid Base64 PTY input"))?
            } else {
                data.into_bytes()
            };
            session.write_input(&data).map_err(|error| native(&error))?;
            Ok(ProviderReply::Input)
        }
        ProviderRequest::Resize { rows, cols, .. } => {
            PtyOperation::Resize { rows, cols }
                .validate()
                .map_err(invalid)?;
            session.resize(rows, cols).map_err(|error| native(&error))?;
            Ok(ProviderReply::Resize)
        }
        ProviderRequest::Snapshot { .. } => Ok(ProviderReply::Snapshot(session.attach_snapshot())),
        ProviderRequest::History(request) => {
            let request = PtyHistoryRequest::from(request);
            session
                .with_screen(|screen| screen.history(&request))
                .map(ProviderReply::History)
                .map_err(|error| invalid(error.as_str()))
        }
        ProviderRequest::Close { .. } => unreachable!("close awaits session settlement"),
    }
}

fn session_id(request: &ProviderRequest) -> &str {
    match request {
        ProviderRequest::Spawn(request) => &request.session_id,
        ProviderRequest::History(request) => &request.session_id,
        ProviderRequest::Input { session_id, .. }
        | ProviderRequest::Resize { session_id, .. }
        | ProviderRequest::Snapshot { session_id }
        | ProviderRequest::Close { session_id } => session_id,
    }
}

fn bounded(message: &str) -> String {
    let mut end = message.len().min(MAX_TERMINAL_PROVIDER_LABEL_BYTES);
    while !message.is_char_boundary(end) {
        end -= 1;
    }
    message[..end].into()
}

fn native(message: &str) -> ProviderFailure {
    ProviderFailure::NativeFailure {
        message: bounded(message),
    }
}

fn native_failure(error: NativeError) -> ProviderFailure {
    match error {
        NativeError::Launch(_) => native(&error.to_string()),
        NativeError::Cleanup(_) => ProviderFailure::CleanupFailure {
            message: bounded(&error.to_string()),
        },
    }
}

fn invalid(message: &str) -> ProviderFailure {
    ProviderFailure::InvalidRequest {
        message: bounded(message),
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicI32, Ordering};

    use aleph_protocol::capability::PtySpawnParams;
    use aleph_protocol::terminal_provider::ProviderFrame;
    use aleph_terminal_provider_ipc::write_frame;
    use tokio::io::AsyncReadExt;

    #[tokio::test]
    async fn fatal_cleanup_ends_connection_with_live_input_and_stalled_output() {
        let generation = Generation(91);
        let (mut host_input, input) = tokio::io::duplex(4096);
        let (output, mut host_output) = tokio::io::duplex(1024);
        let failed_pid = Arc::new(AtomicI32::new(0));
        let injected = Arc::clone(&failed_pid);
        let mut provider = tokio::spawn(run_connection(input, output, move || {
            Ok(Owner::fail_reap_once(injected))
        }));
        write_frame(
            &mut host_input,
            &HostFrame::Hello {
                protocol: TERMINAL_PROVIDER_PROTOCOL,
                generation,
                nonce: [1; 16],
            },
        )
        .await
        .unwrap();
        assert!(matches!(
            read_frame(&mut host_output).await.unwrap().unwrap(),
            ProviderFrame::Hello { .. }
        ));
        let dir = tempfile::tempdir().unwrap();
        let terminal = TerminalSpawn {
            session_id: "fatal".into(),
            params: PtySpawnParams {
                command: Some("/bin/sh".into()),
                args: vec![
                    "-c".into(),
                    "while [ ! -f release ]; do sleep .02; done; exit 23".into(),
                ],
                cwd: Some(dir.path().to_string_lossy().into_owned()),
                rows: 600,
                cols: 100,
                ..Default::default()
            },
            scrollback_lines: 50,
        };
        write_frame(
            &mut host_input,
            &HostFrame::Request {
                generation,
                id: RequestId(1),
                request: ProviderRequest::Spawn(terminal),
            },
        )
        .await
        .unwrap();
        let pid = loop {
            if let Some(ProviderFrame::Response {
                result: Ok(ProviderReply::Spawn { pid: Some(pid), .. }),
                ..
            }) = read_frame(&mut host_output).await.unwrap()
            {
                break pid;
            }
        };
        failed_pid.store(pid as i32, Ordering::Release);
        write_frame(
            &mut host_input,
            &HostFrame::Request {
                generation,
                id: RequestId(2),
                request: ProviderRequest::Snapshot {
                    session_id: "fatal".into(),
                },
            },
        )
        .await
        .unwrap();
        // The physical frame header announces a selected response larger than
        // the pipe. Keep its body unread and the request channel open.
        use aleph_protocol::framing::{decode_header, DEFAULT_MAX_PAYLOAD_BYTES, HEADER_BYTES};
        const RESPONSE: &[u8] = b"{\"message\":{\"response\":";
        let length = loop {
            let mut header = [0; HEADER_BYTES];
            host_output.read_exact(&mut header).await.unwrap();
            let length = decode_header(header, DEFAULT_MAX_PAYLOAD_BYTES).unwrap();
            let mut prefix = [0; RESPONSE.len()];
            host_output.read_exact(&mut prefix).await.unwrap();
            if prefix == RESPONSE {
                break length;
            }
            let mut rest = vec![0; length as usize - prefix.len()];
            host_output.read_exact(&mut rest).await.unwrap();
        };
        assert!(length > 1024, "selected reply must block output");
        // A second snapshot waits behind the selected frame's large-response
        // reservation. Failure must interrupt that wait as well.
        write_frame(
            &mut host_input,
            &HostFrame::Request {
                generation,
                id: RequestId(3),
                request: ProviderRequest::Snapshot {
                    session_id: "fatal".into(),
                },
            },
        )
        .await
        .unwrap();
        tokio::task::yield_now().await;
        std::fs::write(dir.path().join("release"), []).unwrap();
        let observed = tokio::time::timeout(Duration::from_secs(3), &mut provider).await;
        if observed.is_err() {
            drop(host_input);
            let _ = provider.await;
        }
        let error = observed
            .expect("fatal cleanup waited for protocol pipe activity")
            .unwrap()
            .unwrap_err();
        assert!(
            matches!(error, RunError::Cleanup(message) if message.contains("injected cleanup failure"))
        );
        assert_eq!(
            failed_pid.load(Ordering::Acquire),
            -1,
            "fixture never injected the cleanup failure"
        );
    }
    async fn read_provider(output: &mut tokio::io::DuplexStream) -> Option<ProviderFrame> {
        tokio::time::timeout(Duration::from_secs(12), read_frame(output))
            .await
            .expect("provider frame deadline")
            .unwrap()
    }

    async fn send_hello(input: &mut tokio::io::DuplexStream, generation: Generation) {
        write_frame(
            input,
            &HostFrame::Hello {
                protocol: TERMINAL_PROVIDER_PROTOCOL,
                generation,
                nonce: [2; 16],
            },
        )
        .await
        .unwrap();
    }

    async fn send_spawn(
        input: &mut tokio::io::DuplexStream,
        generation: Generation,
        id: RequestId,
        name: &str,
        command: &str,
    ) {
        write_frame(
            input,
            &HostFrame::Request {
                generation,
                id,
                request: ProviderRequest::Spawn(TerminalSpawn {
                    session_id: name.into(),
                    params: PtySpawnParams {
                        command: Some("/bin/sh".into()),
                        args: vec!["-c".into(), command.into()],
                        ..Default::default()
                    },
                    scrollback_lines: 0,
                }),
            },
        )
        .await
        .unwrap();
    }

    async fn await_handoff(pause: &crate::process::unix::LaunchPause) -> i32 {
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if let Some(pid) = pause.arrived() {
                    return pid;
                }
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await
        .expect("registered child did not reach the delayed handoff")
    }

    #[tokio::test]
    async fn delayed_exec_allows_independent_launch_then_stop() {
        let generation = Generation(92);
        let (mut host_input, input) = tokio::io::duplex(4096);
        let (output, mut host_output) = tokio::io::duplex(4096);
        let pause = crate::process::unix::LaunchPause::new();
        let owner = Owner::pausing("delayed", pause.clone(), None);
        let provider = tokio::spawn(run_connection(input, output, move || Ok(owner)));
        send_hello(&mut host_input, generation).await;
        assert!(matches!(
            read_provider(&mut host_output).await,
            Some(ProviderFrame::Hello { .. })
        ));
        send_spawn(
            &mut host_input,
            generation,
            RequestId(1),
            "delayed",
            "exit 23",
        )
        .await;
        let delayed_pid = await_handoff(&pause).await;
        let independent = std::time::Instant::now();
        send_spawn(
            &mut host_input,
            generation,
            RequestId(2),
            "independent",
            "read line",
        )
        .await;
        let independent_pid = loop {
            if let Some(ProviderFrame::Response { id, result, .. }) =
                read_provider(&mut host_output).await
            {
                assert_eq!(id, RequestId(2), "delayed launch crossed the fixture gate");
                let ProviderReply::Spawn { pid: Some(pid), .. } = result.unwrap() else {
                    panic!("missing Spawn PID");
                };
                break pid;
            }
        };
        assert_eq!(pause.arrived(), Some(delayed_pid));
        let independent_ms = independent.elapsed().as_millis();
        pause.release();
        let mut confirmed = false;
        loop {
            match read_provider(&mut host_output)
                .await
                .expect("provider exited early")
            {
                ProviderFrame::Response {
                    id: RequestId(1),
                    result: Ok(ProviderReply::Spawn { pid: Some(pid), .. }),
                    ..
                } => {
                    assert_eq!(pid, delayed_pid as u32);
                    confirmed = true;
                }
                ProviderFrame::Event {
                    session_id,
                    event: aleph_protocol::terminal_provider::ProviderEvent::Exit { exit_code, .. },
                    ..
                } if session_id == "delayed" => {
                    assert!(confirmed);
                    assert_eq!(exit_code, Some(23));
                    break;
                }
                _ => {}
            }
        }
        let stopped = std::time::Instant::now();
        write_frame(&mut host_input, &HostFrame::Stop { generation })
            .await
            .unwrap();
        loop {
            if let ProviderFrame::Stopped { generation: actual } = read_provider(&mut host_output)
                .await
                .expect("no Stopped receipt")
            {
                assert_eq!(actual, generation);
                break;
            }
        }
        provider.await.unwrap().unwrap();
        assert!(!std::path::Path::new(&format!("/proc/{independent_pid}")).exists());
        eprintln!("handoff receipt delayed_pid={delayed_pid} independent_pid={independent_pid} independent_ms={independent_ms} exit=23 stop_ms={}", stopped.elapsed().as_millis());
    }

    #[tokio::test]
    async fn expired_exec_reports_first_failure_and_suppresses_stopped_on_unconfirmed_cleanup() {
        let generation = Generation(93);
        let (mut host_input, input) = tokio::io::duplex(4096);
        let (output, mut host_output) = tokio::io::duplex(4096);
        let pause = crate::process::unix::LaunchPause::new();
        let failed = Arc::new(AtomicI32::new(0));
        let owner = Owner::pausing("delayed", pause.clone(), Some(failed.clone()));
        let provider = tokio::spawn(run_connection(input, output, move || Ok(owner)));
        send_hello(&mut host_input, generation).await;
        assert!(matches!(
            read_provider(&mut host_output).await,
            Some(ProviderFrame::Hello { .. })
        ));
        let start = std::time::Instant::now();
        send_spawn(
            &mut host_input,
            generation,
            RequestId(1),
            "delayed",
            "exit 23",
        )
        .await;
        let pid = await_handoff(&pause).await;
        failed.store(pid, Ordering::Release);
        write_frame(&mut host_input, &HostFrame::Stop { generation })
            .await
            .unwrap();
        assert!(
            read_provider(&mut host_output).await.is_none(),
            "unconfirmed settlement emitted a frame"
        );
        let error = provider.await.unwrap().unwrap_err();
        let RunError::Cleanup(message) = error else {
            panic!("expected cleanup failure: {error}");
        };
        assert!(message.contains(&format!("PID {pid} birth ")), "{message}");
        assert!(
            message.contains("first failure: terminal launch handoff deadline expired"),
            "{message}"
        );
        assert!(message.contains("injected cleanup failure"), "{message}");
        assert_eq!(failed.load(Ordering::Acquire), -1);
        assert!(
            !std::path::Path::new(&format!("/proc/{pid}")).exists(),
            "shutdown retry did not wait the retained child"
        );
        assert!(start.elapsed() < Duration::from_secs(15));
        eprintln!(
            "deadline receipt elapsed_ms={} stopped=false present_after_retry=false {message}",
            start.elapsed().as_millis()
        );
    }
}
