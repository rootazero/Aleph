//! Opt-in, same-account Desktop Gateway ingress. No legacy network privileges apply.

use std::{
    io,
    net::{IpAddr, Ipv4Addr},
    path::Path,
    time::Duration,
};

use aleph_client::local_ipc::{
    parse_desktop_response, parse_request_payload, read_frame, write_frame, DesktopReply,
    HELLO_TIMEOUT, MAX_FRAME_BYTES, MAX_INFLIGHT,
};
use aleph_protocol::panel_voice::{
    is_capture_control, is_native_capture_method, VOICE_TURN_CANCEL_METHOD,
};
use aleph_protocol::system_hello::{Feature, HelloLimits};
use futures_util::{stream::FuturesUnordered, StreamExt};
use serde_json::Value;
use tokio::{
    io::{AsyncRead, AsyncWrite},
    sync::{oneshot, OwnedSemaphorePermit, Semaphore},
    task::JoinSet,
    time::{sleep_until, timeout, Instant},
};
use tokio_util::sync::CancellationToken;

use super::{
    cleanup,
    dispatch::{active_local_owner, DispatchPeer},
    event_admission::{next_received, V1Event, V1EventFeed},
    reply_writer::Writes,
    rpc, ConnectionContext,
};
use crate::{
    cluster::PendingInvokes,
    gateway::{
        handlers::{system_hello, workbench},
        lane::ChannelClass,
        protocol::{
            JsonRpcRequest, JsonRpcResponse, AUTH_REQUIRED, INTERNAL_ERROR, INVALID_PARAMS,
            METHOD_NOT_FOUND,
        },
        security::store::OWNER_USER_ID,
        server::{ConnectionState, GatewaySharedState, ServingReadiness},
    },
    sync_primitives::Arc,
};

#[cfg(unix)]
use tokio::net::UnixListener;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(in crate::gateway::server) use windows::{bind, serve};

const MAX_CONNECTIONS: usize = 8;
const WIRE_BUDGET: usize = 16 * 1024 * 1024;
const CAPTURE_CONTROL_SLOTS: usize = 3;
const CAPTURE_CONTROL_BYTES: usize = 4096;
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
const NO_NETWORK_ORIGIN: IpAddr = IpAddr::V4(Ipv4Addr::UNSPECIFIED);

#[cfg(unix)]
pub(in crate::gateway::server) fn bind(path: &Path) -> io::Result<UnixListener> {
    let path = aleph_client::local_ipc::unix::private_endpoint(path)?;
    // Bind never replaces an occupied entry. The caller owns the directory
    // and supplies a fresh path; we never mutate its entries after bind.
    UnixListener::bind(path)
}

pub(in crate::gateway::server) struct ListenerExit {
    readiness: ServingReadiness,
    exited: oneshot::Sender<()>,
}

impl ListenerExit {
    pub(in crate::gateway::server) fn new(
        readiness: ServingReadiness,
        exited: oneshot::Sender<()>,
    ) -> Self {
        Self { readiness, exited }
    }

    fn retire<L>(self, listener: L) {
        // Withdraw before the endpoint closes, then notify the serving owner before peer drain.
        self.readiness.withdraw();
        drop(listener);
        let _ = self.exited.send(());
    }
}

#[cfg(unix)]
pub(in crate::gateway::server) async fn serve(
    listener: UnixListener,
    state: Arc<GatewaySharedState>,
    stop: CancellationToken,
    exit: ListenerExit,
) -> io::Result<()> {
    let mut tasks = JoinSet::new();
    let result = loop {
        tokio::select! {
            biased;
            _ = stop.cancelled() => break Ok(()),
            Some(completed) = tasks.join_next(), if !tasks.is_empty() => {
                if let Err(error) = completed {
                    tracing::warn!(%error, "Desktop IPC connection task failed");
                }
            }
            accepted = listener.accept(), if tasks.len() < MAX_CONNECTIONS => {
                let stream = match accepted {
                    Ok((stream, _)) => stream,
                    Err(error) => break Err(error),
                };
                if aleph_client::local_ipc::unix::require_same_user(&stream).is_err() {
                    continue;
                }
                let state = state.clone();
                let stop = stop.clone();
                tasks.spawn(async move {
                    let (read, write) = stream.into_split();
                    let mut cleanup = None;
                    if let Err(error) = serve_peer(read, write, state, stop, &mut cleanup).await {
                        tracing::debug!(kind = ?error.kind(), "Desktop IPC peer closed");
                    }
                    if let Some(cleanup) = cleanup {
                        cleanup.finish().await;
                    }
                });
            }
        }
    };
    exit.retire(listener);
    while let Some(completed) = tasks.join_next().await {
        if let Err(error) = completed {
            tracing::warn!(%error, "Desktop IPC connection teardown failed");
        }
    }
    result
}

async fn serve_peer(
    mut read: impl AsyncRead + Unpin,
    mut write: impl AsyncWrite + Unpin,
    state: Arc<GatewaySharedState>,
    stop: CancellationToken,
    cleanup: &mut Option<PeerCleanup>,
) -> io::Result<()> {
    let Some(store) = state
        .security_store
        .clone()
        .filter(|store| active_local_owner(store).is_some())
    else {
        return Ok(());
    };
    let id = format!("ipc-{}", uuid::Uuid::new_v4());
    let hello = tokio::select! {
        biased;
        _ = stop.cancelled() => return Ok(()),
        result = timeout(HELLO_TIMEOUT, read_request(&mut read)) => result.map_err(io::Error::other)??,
    };
    let Some((_, request)) = hello else {
        return Ok(());
    };
    let (hello, granted) = if request.method == "system.hello" {
        system_hello::negotiate(
            request,
            id.clone(),
            HelloLimits {
                max_message_bytes: u64::from(MAX_FRAME_BYTES),
                max_inflight_requests: MAX_INFLIGHT,
            },
            system_hello::subject_for(&store, OWNER_USER_ID),
            &super::mounted_v1_features(
                state.middleware_chain.selection_methods_mounted(),
                state.middleware_chain.research_queries_mounted(),
                state.middleware_chain.design_review_methods_mounted(),
                state.middleware_chain.application_queries_mounted(),
                true,
            ),
            crate::Config::first_ai_required(),
        )
    } else {
        (
            JsonRpcResponse::error(request.id, AUTH_REQUIRED, "system.hello must be first"),
            Vec::new(),
        )
    };
    if let Some(error) = &hello.error {
        let response = serialize(&hello)?;
        let response = if response_fits(&response, None) {
            response
        } else {
            serialize(&JsonRpcResponse::error(
                hello.id.clone(),
                error.code,
                "system.hello rejected",
            ))?
        };
        return send(&mut write, &response).await;
    }
    let Some(role) = active_local_owner(&store) else {
        return Ok(());
    };
    {
        let mut connections = state.connections.write().await;
        if connections.len() >= state.max_connections || stop.is_cancelled() {
            return Ok(());
        }
        let mut row = ConnectionState::new(NO_NETWORK_ORIGIN, false);
        row.first_message = false;
        row.caller_user = Some(OWNER_USER_ID.to_owned());
        row.caller_role = role.to_owned();
        row.permissions = crate::gateway::event_scope::scope_for_role(role);
        connections.insert(id.clone(), row);
    }
    let ctx =
        ConnectionContext::from_shared(&state, ChannelClass::Desktop, NO_NETWORK_ORIGIN, false);
    let cancellation = stop.child_token();
    let _cancel_on_close = cancellation.clone().drop_guard();
    // Subscribed before the hello reply is written, so no frame published
    // after the client learns it may expect events is missed.
    let mut events = granted.contains(&Feature::LiveEvents).then(|| {
        let mut feed =
            V1EventFeed::subscribe(&ctx, id.clone(), None, MAX_FRAME_BYTES as usize, &granted);
        feed.desktop_ipc = true;
        feed
    });
    let desktop_long_history = granted.contains(&Feature::DesktopLongHistory);
    let mut peer = DispatchPeer::desktop(
        state.connections.clone(),
        id.clone(),
        store,
        cancellation,
        events.is_some(),
    )
    .with_features(granted);
    let _management = peer.bind_management();
    let executor = rpc::RpcExecutor {
        middleware: ctx.middleware_chain.clone(),
        lanes: ctx.lane_manager.clone(),
        idempotency: ctx.idempotency_guard.clone(),
        class: ctx.channel_class,
    };

    let result = tokio::select! {
        biased;
        _ = stop.cancelled() => Ok(()),
        result = async {
            send(&mut write, &serialize(&hello)?).await?;
            cleanup::join_v1_presence(&ctx, &id, None, "desktop");
            // Ordinary jobs own their slot through write acknowledgment. One
            // live event and one control reply have independent slots.
            // Ordinary replies, capture controls, turn cancel and one event.
            let (writes, mut outgoing) =
                Writes::<IpcWrite>::queue(MAX_INFLIGHT as usize + CAPTURE_CONTROL_SLOTS + 2);
            let writer = async {
                while let Some((frame, sent)) =
                    Writes::next_frame(&mut outgoing, &ctx, &id, &peer, |wire| {
                        Some(IpcWrite::without_input_permit(wire))
                    })
                    .await
                {
                    if frame.requires_live_peer && peer.snapshot().await.is_none() {
                        return Ok(());
                    }
                    send(&mut write, &frame.text).await?;
                    let _ = sent.send(());
                }
                Ok(())
            };
            tokio::select! {
                biased;
                result = writer => result,
                result = serve_requests(&mut read, &writes, &executor, &peer, &ctx, &mut events,
                    desktop_long_history) => result,
            }
        } => result,
    };
    *cleanup = Some(PeerCleanup { id, ctx, peer });
    result
}

struct PeerCleanup {
    id: String,
    ctx: ConnectionContext,
    peer: DispatchPeer,
}

impl PeerCleanup {
    async fn finish(self) {
        self.peer.drain_desktop_voice().await;
        cleanup::run_cleanup(&self.id, &self.ctx, &Arc::new(PendingInvokes::new())).await;
    }
}

struct IpcWrite {
    text: String,
    requires_live_peer: bool,
    _input_permit: Option<OwnedSemaphorePermit>,
}

impl IpcWrite {
    fn without_input_permit(text: String) -> Self {
        Self {
            text,
            requires_live_peer: false,
            _input_permit: None,
        }
    }
}

async fn read_request(
    reader: &mut (impl AsyncRead + Unpin),
) -> io::Result<Option<(String, JsonRpcRequest)>> {
    read_frame(reader)
        .await?
        .map(|text| parse_request(&text).map(|request| (text, request)))
        .transpose()
}

fn parse_request(text: &str) -> io::Result<JsonRpcRequest> {
    let request: JsonRpcRequest =
        serde_json::from_value(parse_request_payload(text)?).map_err(io::Error::other)?;
    if request.jsonrpc != "2.0"
        || !request
            .id
            .as_ref()
            .is_some_and(|id| id.is_string() || id.is_i64() || id.is_u64())
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid IPC RPC envelope",
        ));
    }
    Ok(request)
}

async fn serve_requests(
    read: &mut (impl AsyncRead + Unpin),
    writes: &Writes<IpcWrite>,
    executor: &rpc::RpcExecutor,
    peer: &DispatchPeer,
    ctx: &ConnectionContext,
    events: &mut Option<V1EventFeed>,
    long_history: bool,
) -> io::Result<()> {
    let mut jobs = FuturesUnordered::new();
    let budget = std::sync::Arc::new(Semaphore::new(WIRE_BUDGET));
    let capture_control_budget = std::sync::Arc::new(Semaphore::new(
        CAPTURE_CONTROL_SLOTS * CAPTURE_CONTROL_BYTES,
    ));
    let mut active: Vec<(Value, bool)> = Vec::new();
    let mut pending_replies: Vec<(Value, oneshot::Receiver<()>)> = Vec::new();
    let mut pending_control: Option<(Value, oneshot::Receiver<()>)> = None;
    let mut pending_event: Option<oneshot::Receiver<()>> = None;
    let mut lost_deadline = None;
    loop {
        // Stage one hard-capped frame without waiting for a job's byte lease.
        // Preserve partial reads across writes, including the terminal warning.
        let frame = read_frame(read);
        tokio::pin!(frame);
        let next = loop {
            tokio::select! {
                biased;
                ack = async { pending_event.as_mut().expect("pending event").await }, if pending_event.is_some() => {
                    ack.map_err(io::Error::other)?;
                    pending_event = None;
                    if lost_deadline.is_some() {
                        return Ok(());
                    }
                }
                _ = async { sleep_until(lost_deadline.expect("terminal event deadline")).await }, if lost_deadline.is_some() => {
                    return Err(io::Error::new(io::ErrorKind::TimedOut, "IPC event loss warning timed out"));
                }
                completed = jobs.next(), if !jobs.is_empty() && lost_deadline.is_none() => {
                    if let Some((id, response, reply, transcript_read, permit)) = completed {
                        let id: Value = id;
                        let response: String = response?;
                        let text = ipc_response(response, &id, reply)?;
                        let ack = enqueue(writes, IpcWrite {
                            text,
                            requires_live_peer: transcript_read,
                            _input_permit: Some(permit),
                        })?;
                        #[cfg(test)]
                        tests::observe_capture_reply_queued(&id);
                        pending_replies.push((id, ack));
                    }
                }
                // Live events: admitted in the body, not the branch, so a
                // completion or read winning the race never drops a frame.
                received = next_received(events), if pending_event.is_none() => {
                    let feed = events.as_mut().expect("only a feed yields frames");
                    let event = match feed.admit(ctx, received).await {
                        None => continue,
                        Some(V1Event::Send(frame)) => IpcWrite::without_input_permit(frame),
                        Some(V1Event::Plan(wire)) => {
                            pending_event = Some(writes.enqueue_plan(wire).ok_or_else(queue_full)?);
                            continue;
                        }
                        Some(V1Event::DirectoryInvalidation(text, admission)) => {
                            let frame = IpcWrite::without_input_permit(text);
                            pending_event = Some(writes.enqueue_directory_invalidation(frame, admission).ok_or_else(queue_full)?);
                            continue;
                        }
                        Some(V1Event::ChatPresentation(text)) => IpcWrite {
                            text,
                            requires_live_peer: true,
                            _input_permit: None,
                        },
                        Some(V1Event::Lost(warning)) => {
                            lost_deadline = Some(Instant::now() + WRITE_TIMEOUT);
                            IpcWrite::without_input_permit(warning)
                        }
                        Some(V1Event::Close(_)) => return Ok(()),
                    };
                    pending_event = Some(enqueue(writes, event)?);
                }
                request = &mut frame => break request?,
            }
        };
        let Some(text) = next else {
            return Ok(());
        };
        // Keep observing the transport, but don't let invalid RPC payloads
        // interrupt the terminal warning before its write acknowledgment.
        if lost_deadline.is_some() {
            continue;
        }
        let request = parse_request(&text)?;
        let id = request.id.clone().expect("validated request id");
        pending_replies.retain_mut(|(id, ack)| {
            if ack.try_recv().is_ok() {
                active.retain(|(entry, _)| entry != id);
                return false;
            }
            true
        });
        if pending_control
            .as_mut()
            .is_some_and(|(_, ack)| ack.try_recv().is_ok())
        {
            pending_control = None;
        }
        if active.iter().any(|(entry, _)| entry == &id)
            || pending_control
                .as_ref()
                .is_some_and(|(pending, _)| pending == &id)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "duplicate IPC request id",
            ));
        }
        if request.method == VOICE_TURN_CANCEL_METHOD {
            // Reject control pipelining before it can execute or allocate a reply.
            if pending_control.is_some() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "IPC control request limit exceeded",
                ));
            }
            let response = execute(executor, peer, &text, &request).await?;
            let text = ipc_response(response, &id, DesktopReply::Ordinary)?;
            let ack = enqueue(writes, IpcWrite::without_input_permit(text))?;
            pending_control = Some((id, ack));
            continue;
        }
        // Readiness and teardown can wait on the device, so they must not
        // block the reader. Reserve limited capacity outside the ordinary
        // jobs budget, including until each control reply is written.
        let capture_control = is_capture_control(&request.method);
        let in_flight = active
            .iter()
            .filter(|(_, control)| *control == capture_control)
            .count();
        let pool = if capture_control {
            if in_flight >= CAPTURE_CONTROL_SLOTS || text.len() > CAPTURE_CONTROL_BYTES {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "IPC capture control limit exceeded",
                ));
            }
            &capture_control_budget
        } else {
            if in_flight >= MAX_INFLIGHT as usize {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "IPC request limit exceeded",
                ));
            }
            &budget
        };
        // Never wait for byte budget while owning the only reader.
        let permit = pool
            .clone()
            .try_acquire_many_owned(text.len() as u32)
            .map_err(|_| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "IPC request byte budget exceeded",
                )
            })?;
        active.push((id.clone(), capture_control));
        jobs.push(async move {
            let transcript_read = matches!(
                request.method.as_str(),
                aleph_protocol::chat_transcript::CHAT_TRANSCRIPT_DETAILS_METHOD
                    | "trace.tool_output"
                    | "context.breakdown"
            );
            let result = execute(executor, peer, &text, &request).await;
            (
                id,
                result,
                match DesktopReply::for_method(&request.method) {
                    DesktopReply::ChatHistory if !long_history => DesktopReply::Ordinary,
                    reply => reply,
                },
                transcript_read,
                permit,
            )
        });
    }
}

fn enqueue(writes: &Writes<IpcWrite>, frame: IpcWrite) -> io::Result<oneshot::Receiver<()>> {
    writes.enqueue(frame).ok_or_else(queue_full)
}

fn queue_full() -> io::Error {
    io::Error::new(io::ErrorKind::WouldBlock, "IPC response queue exceeded")
}

async fn execute(
    executor: &rpc::RpcExecutor,
    peer: &DispatchPeer,
    text: &str,
    request: &JsonRpcRequest,
) -> io::Result<String> {
    if !super::v1_request_mounted(request)
        && !matches!(
            request.method.as_str(),
            "capabilities.describe"
                | "channels.status"
                | "channel.send"
                | "wizard.firstAIStatus"
                | "wizard.discoverLocal"
                | "wizard.connectFirstAI"
        )
        && !is_native_capture_method(&request.method)
        && request.method != aleph_protocol::browser_workspace::BROWSER_WORKSPACE_METHOD
        && request.method != aleph_protocol::browser_live::DESIGN_PREVIEW_METHOD
    {
        return serialize(&JsonRpcResponse::error(
            request.id.clone(),
            METHOD_NOT_FOUND,
            "method not mounted on Desktop IPC",
        ));
    }
    let Some(caller) = peer.snapshot().await else {
        return serialize(&JsonRpcResponse::error(
            request.id.clone(),
            AUTH_REQUIRED,
            "IPC owner unavailable",
        ));
    };
    match rpc::prepare(request, &caller, false) {
        Ok(plan) => {
            if let Err(error) = workbench::check_desktop_request(request, text) {
                return serialize(&JsonRpcResponse::error(
                    request.id.clone(),
                    INVALID_PARAMS,
                    error.to_string(),
                ));
            }
            Ok(executor.execute(text, request, plan, peer, &caller).await)
        }
        Err(error) => serialize(&error),
    }
}

fn serialize(response: &JsonRpcResponse) -> io::Result<String> {
    serde_json::to_string(response).map_err(io::Error::other)
}

// A large Core result is a correlated RPC error, not a transport failure.
fn ipc_response(text: String, id: &Value, reply: DesktopReply) -> io::Result<String> {
    if response_fits(&text, Some((id, reply))) {
        return Ok(text);
    }
    serialize(&JsonRpcResponse::error(
        Some(id.clone()),
        INTERNAL_ERROR,
        "response exceeds Desktop IPC limits",
    ))
}

fn response_fits(text: &str, expected: Option<(&Value, DesktopReply)>) -> bool {
    parse_desktop_response(text, |id| {
        expected.and_then(|(request_id, kind)| (id == request_id).then_some(kind))
    })
    .is_ok()
}

async fn send(write: &mut (impl AsyncWrite + Unpin), text: &str) -> io::Result<()> {
    timeout(WRITE_TIMEOUT, write_frame(write, text))
        .await
        .map_err(io::Error::other)?
}

#[cfg(test)]
mod tests;
