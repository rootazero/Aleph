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

use crate::process::{dimensions, NativeError, Owner};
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
    run_connection(tokio::io::stdin(), tokio::io::stdout(), Owner::standalone).await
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
        let read = read_requests(&mut input, generation, requests, worker, routed, &shutdown);
        let write = async {
            while writer.write_next(&mut output).await? {}
            Ok(())
        };
        tokio::pin!(read, write);
        tokio::select! {
            result = &mut read => result,
            result = &mut write => result,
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
                shutdown.send_replace(Shutdown::Stop);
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
                    if *shutdown.borrow() == Shutdown::Running { control.send_replace(Shutdown::Disconnected); }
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
                            owner = Some(tokio::task::spawn_blocking(launch).await?.map_err(|error| error.to_string()));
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
            failure.get_or_insert(error);
        }
    }
    drop(owner);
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
        response = output.reserve_response(permit) => response.and_then(|response| response.send_response(Ok(reply))).map(|()| true),
    };
    if !matches!(published, Ok(true)) {
        stop_session(&session).await?;
        return published.map(|_| ()).map_err(RunError::from);
    }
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
    let commands = serve_session(&session, &output, &events, &mut operations, &mut shutdown);
    tokio::pin!(screens, commands);
    tokio::select! {
        result = &mut commands => result,
        () = &mut screens => unreachable!("screen loop does not settle the session"),
    }
}

async fn serve_session(
    session: &Arc<PtySession>,
    output: &ProviderOutputSender,
    events: &SessionOutput,
    operations: &mut mpsc::Receiver<Operation>,
    shutdown: &mut watch::Receiver<Shutdown>,
) -> Result<(), RunError> {
    loop {
        let (request, permit) = tokio::select! {
            biased;
            _ = stopping(shutdown) => return stop_session(session).await,
            exit = session.wait_for_exit() => {
                let evidence = exit.map_err(RunError::Cleanup)?;
                tokio::select! {
                    _ = stopping(shutdown) => {},
                    result = events.send_exit(evidence.exit_code, || session.with_screen(Screen::visible_text)) => result?,
                }
                return reject_unserved(&session.id, output, operations, shutdown).await;
            }
            operation = operations.recv() => match operation {
                Some(operation) => operation,
                None => return stop_session(session).await,
            },
        };
        let response = tokio::select! {
            biased;
            _ = stopping(shutdown) => return stop_session(session).await,
            response = output.reserve_response(permit) => match response {
                Ok(response) => response,
                Err(error) => { stop_session(session).await?; return Err(error.into()); }
            },
        };
        let result = if matches!(request, ProviderRequest::Close { .. }) {
            let terminal = Arc::clone(session);
            match tokio::task::spawn_blocking(move || terminal.request_stop()).await? {
                Ok(_) => {
                    session.wait_for_exit().await.map_err(RunError::Cleanup)?;
                    Ok(ProviderReply::Close {
                        screen: session.with_screen(Screen::visible_text),
                    })
                }
                Err(error) => Err(native_failure(error)),
            }
        } else {
            let terminal = Arc::clone(session);
            let mut work = tokio::task::spawn_blocking(move || operate(&terminal, request));
            tokio::select! {
                biased;
                _ = stopping(shutdown) => {
                    stop_session(session).await?;
                    let _ = work.await?;
                    return Ok(());
                }
                result = &mut work => result?,
            }
        };
        if let Err(error) = response.send_response(result) {
            stop_session(session).await?;
            return Err(error.into());
        }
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
    tokio::task::spawn_blocking(move || terminal.request_stop())
        .await?
        .map_err(|error| RunError::Cleanup(error.to_string()))?;
    session.wait_for_exit().await.map_err(RunError::Cleanup)?;
    Ok(())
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
