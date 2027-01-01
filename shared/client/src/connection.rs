//! WebSocket client for Aleph Gateway
//!
//! This module provides a JSON-RPC 2.0 client over WebSocket,
//! using only types from `aleph-protocol`.

use std::sync::{Arc, Weak};
use std::time::Duration;

use aleph_protocol::{
    jsonrpc::AUTH_REQUIRED, system_hello::Feature, JsonRpcError, JsonRpcRequest, JsonRpcResponse,
    StreamEvent,
};
use futures_util::{SinkExt, StreamExt};
use serde::{de::DeserializeOwned, Serialize};
use serde_json::Value;
use tokio::net::TcpStream;
use tokio::sync::{mpsc, watch, Mutex};
use tokio_tungstenite::{
    connect_async_tls_with_config, tungstenite::Message, MaybeTlsStream, WebSocketStream,
};
use tracing::{debug, error, info, warn};

use crate::config::CliConfig;
use crate::credential::{ensure_credential_transport, DeviceCredential, VerifiedIdentity};
use crate::error::{CliError, CliResult};
use crate::tls;
use aleph_protocol::workbench::answer::CHAT_ANSWER_TOPIC;

mod local_gateway;
pub use local_gateway::LocalGatewayProof;
mod panel_voice;
mod requests;
use requests::RequestState;

#[cfg(all(test, any(unix, windows)))]
mod local_ipc_tests;

/// Source permissions from one validated, ready Panel connection.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WorkspaceSelectionV3 {
    pub paragraph: bool,
    pub time: bool,
}

impl WorkspaceSelectionV3 {
    fn from_features(features: &[Feature]) -> Self {
        use aleph_protocol::{system_hello::admits_selection_v3, workbench::selection::Component};
        Self {
            paragraph: admits_selection_v3(features, &Component::Paragraph),
            time: admits_selection_v3(features, &Component::Chart),
        }
    }

    pub fn granted(self) -> bool {
        self.paragraph || self.time
    }
}

fn valid_feature_grant(requested: &[Feature], granted: &[Feature]) -> bool {
    granted
        .iter()
        .enumerate()
        .all(|(index, feature)| requested.contains(feature) && !granted[..index].contains(feature))
        && (!granted.contains(&Feature::WorkspaceDesignReviewV1)
            || aleph_protocol::system_hello::admits_design_review(granted))
        && (!granted.contains(&Feature::WorkspaceSelectionV4)
            || aleph_protocol::system_hello::admits_selection_v4(granted))
        && (!granted.contains(&Feature::WorkspaceAppsV1)
            || aleph_protocol::system_hello::admits_workspace_apps(granted))
        && (!granted.contains(&Feature::WorkspaceSelectionV3)
            || WorkspaceSelectionV3::from_features(granted).granted())
        && (!granted.contains(&Feature::WorkspaceSelectionV2)
            || [
                Feature::WorkspaceV1,
                Feature::WorkspaceCatalogV2,
                Feature::LiveEvents,
                Feature::ChatTranscript,
            ]
            .iter()
            .all(|feature| granted.contains(feature)))
        && (!granted.contains(&Feature::WorkspaceCatalogV2)
            || granted.contains(&Feature::WorkspaceCatalogV1))
}

type WsStream = WebSocketStream<MaybeTlsStream<TcpStream>>;
type WsReader = futures_util::stream::SplitStream<WsStream>;

#[cfg(any(unix, windows))]
use crate::local_ipc;

#[cfg(unix)]
type LocalReader = tokio::net::unix::OwnedReadHalf;
#[cfg(unix)]
type LocalWriter = tokio::net::unix::OwnedWriteHalf;
#[cfg(windows)]
use tokio::net::windows::named_pipe::NamedPipeClient;
#[cfg(windows)]
type LocalReader = tokio::io::ReadHalf<NamedPipeClient>;
#[cfg(windows)]
type LocalWriter = tokio::io::WriteHalf<NamedPipeClient>;

enum SocketReader {
    WebSocket(WsReader),
    /// Desktop IPC. `live_events`: the hello requested the `live_events`
    /// feature, so id-less notifications are expected after the hello
    /// response. Decided from the request, not the result, because the
    /// server subscribes before it answers and may push right after; the
    /// result is then checked to grant nothing beyond the request.
    #[cfg(any(unix, windows))]
    Local {
        read: LocalReader,
        live_events: bool,
        chat_grant: tokio::sync::oneshot::Receiver<bool>,
    },
}

enum SocketWriter {
    WebSocket(futures_util::stream::SplitSink<WsStream, Message>),
    #[cfg(any(unix, windows))]
    Local(LocalWriter),
}

impl SocketWriter {
    async fn send(&mut self, json: String, socket: &Socket) -> CliResult<()> {
        #[cfg(not(any(unix, windows)))]
        let _ = socket;
        match self {
            Self::WebSocket(write) => Ok(write.send(Message::Text(json.into())).await?),
            #[cfg(any(unix, windows))]
            Self::Local(write) => {
                // Dropping a partially written frame must retire the stream.
                let mut stop_on_drop = StopSocketOnDrop(Some(socket));
                tokio::time::timeout(
                    local_ipc::HELLO_TIMEOUT,
                    local_ipc::write_frame(write, &json),
                )
                .await
                .map_err(|_| CliError::Timeout("IPC frame write timed out".into()))??;
                stop_on_drop.0 = None;
                Ok(())
            }
        }
    }

    async fn close(self) -> CliResult<()> {
        match self {
            Self::WebSocket(mut write) => Ok(write.send(Message::Close(None)).await?),
            #[cfg(any(unix, windows))]
            Self::Local(_) => Ok(()),
        }
    }
}

/// The writer and request table are never repointed to a different socket.
struct Socket {
    peer: Option<std::net::SocketAddr>,
    write: Mutex<Option<SocketWriter>>,
    requests: Arc<RequestState>,
    retain_sent_requests: bool,
    hello_workspace_v1: std::sync::OnceLock<bool>,
    hello_workspace_selection_v2: std::sync::OnceLock<bool>,
    hello_workspace_selection_v4: std::sync::OnceLock<bool>,
    hello_workspace_apps_v1: std::sync::OnceLock<bool>,
    hello_workspace_selection_v3: std::sync::OnceLock<WorkspaceSelectionV3>,
    hello_workspace_design_review_v1: std::sync::OnceLock<bool>,
    hello_chat_answer: std::sync::OnceLock<bool>,
    stop_io: watch::Sender<bool>,
}

fn transport_error(error: &std::io::Error) -> bool {
    use std::io::ErrorKind;
    matches!(
        error.kind(),
        ErrorKind::ConnectionReset
            | ErrorKind::ConnectionAborted
            | ErrorKind::TimedOut
            | ErrorKind::BrokenPipe
    )
}

impl Socket {
    fn split(stream: WsStream) -> (Arc<Self>, SocketReader) {
        let peer = stream.get_ref().get_ref().peer_addr().ok();
        let (write, read) = stream.split();
        (
            Self::new(SocketWriter::WebSocket(write), peer),
            SocketReader::WebSocket(read),
        )
    }

    fn new(write: SocketWriter, peer: Option<std::net::SocketAddr>) -> Arc<Self> {
        let retain_sent_requests = match &write {
            SocketWriter::WebSocket(_) => false,
            #[cfg(any(unix, windows))]
            SocketWriter::Local(_) => true,
        };
        Arc::new(Self {
            peer,
            write: Mutex::new(Some(write)),
            requests: Arc::new(RequestState::new()),
            retain_sent_requests,
            hello_workspace_v1: std::sync::OnceLock::new(),
            hello_workspace_selection_v2: std::sync::OnceLock::new(),
            hello_workspace_selection_v4: std::sync::OnceLock::new(),
            hello_workspace_apps_v1: std::sync::OnceLock::new(),
            hello_workspace_selection_v3: std::sync::OnceLock::new(),
            hello_workspace_design_review_v1: std::sync::OnceLock::new(),
            hello_chat_answer: std::sync::OnceLock::new(),
            stop_io: watch::channel(false).0,
        })
    }

    fn stop(&self) {
        self.requests.close();
        self.stop_io.send_replace(true);
    }

    async fn stopped(&self) {
        let mut stop = self.stop_io.subscribe();
        let _ = stop.wait_for(|stopped| *stopped).await;
    }

    async fn send_text(&self, json: String) -> CliResult<()> {
        self.send_text_if(json, || Ok(())).await
    }

    async fn send_text_if(
        &self,
        json: String,
        before_send: impl FnOnce() -> CliResult<()>,
    ) -> CliResult<()> {
        let mut write = self.write.lock().await;
        if self.requests.is_closed() {
            return Err(CliError::Disconnected("Connection closed by peer".into()));
        }
        let Some(writer) = write.as_mut() else {
            return Err(CliError::Disconnected("Connection closed by peer".into()));
        };
        before_send()?;
        let sent = tokio::select! {
            biased;
            () = self.stopped() => return Err(CliError::Disconnected("Connection closed by peer".into())),
            result = writer.send(json, self) => result,
        };
        if let Err(error) = sent {
            self.stop();
            write.take();
            return Err(error);
        }
        Ok(())
    }

    async fn close(&self) -> CliResult<()> {
        // Prefer a Close frame, but retire the socket even if this future is
        // dropped before it can acquire the writer.
        let _stop_on_drop = StopSocketOnDrop(Some(self));
        self.requests.close();
        let writer = self.write.lock().await.take();
        if let Some(writer) = writer {
            writer.close().await?;
        }
        Ok(())
    }
}

struct CurrentSocket {
    socket: Arc<Socket>,
    continuity: StreamContinuity,
}

/// Queues survive reconnect, but enqueue and epoch replacement are ordered
/// under the same short lock. A reader never awaits a consumer.
struct EventDelivery {
    current: std::sync::Mutex<CurrentSocket>,
    stream: mpsc::Sender<StreamEvent>,
    topic: mpsc::Sender<TopicEvent>,
}

impl EventDelivery {
    fn current(&self) -> std::sync::MutexGuard<'_, CurrentSocket> {
        self.current
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    fn with_current<T>(
        &self,
        socket: &Arc<Socket>,
        publish: impl FnOnce(&mut StreamContinuity) -> T,
    ) -> Option<T> {
        let mut current = self.current();
        if !Arc::ptr_eq(&current.socket, socket) || socket.requests.is_closed() {
            return None;
        }
        Some(publish(&mut current.continuity))
    }
}

struct StopSocketOnDrop<'a>(Option<&'a Socket>);

impl Drop for StopSocketOnDrop<'_> {
    fn drop(&mut self) {
        if let Some(socket) = self.0 {
            socket.stop();
        }
    }
}

/// Deadline on one [`AlephClient::reconnect`] attempt's TCP+TLS handshake.
///
/// A bound, not a policy: the caller decides whether to try again, and it
/// cannot decide anything while an attempt that will never return is still
/// outstanding. Ten seconds is long enough for a loaded gateway on a slow link
/// and short enough that a retry cadence stays a retry cadence.
const RECONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// What one inbound WebSocket text frame turned out to be.
///
/// Kept separate from [`AlephClient::handle_message`] so the wire classifier
/// can be tested without a live socket.
#[derive(Debug)]
enum Inbound {
    /// A reply to a request this client sent.
    Response {
        id: String,
        result: Result<Value, JsonRpcError>,
    },
    /// A server-initiated request that expects a reply.
    ServerRequest { method: String, id: Value },
    /// A gateway stream event, ready for the caller's receiver.
    Event(Box<StreamEvent>),
    /// A gateway topic notification, ready for whoever claimed
    /// [`AlephClient::take_topic_events`].
    Topic(TopicEvent),
    /// The envelope parsed but the payload is not a [`StreamEvent`].
    ///
    /// `loud` separates a broken contract from a frame family this client
    /// simply does not consume: every `stream.*` method promises a
    /// `StreamEvent` (`gateway::events::frame_census` asserts that pairing on
    /// the server side). A `{"method":"event",…}` topic frame missing its
    /// `topic`/`data` pair also lands here quietly (well-formed ones are
    /// [`Inbound::Topic`] since the TUI grew a consumer for them).
    UnhandledNotification {
        method: String,
        loud: bool,
        reason: String,
    },
    /// Not a JSON-RPC frame this client understands.
    Unrecognized,
}

/// A gateway topic notification (`{"method":"event","params":{topic,data,…}}`)
/// — the event plane the Panel consumes (`run.subagent_tree`, `team.*`,
/// kanban topics, …), now deliverable to TUI/CLI callers too.
///
/// Deliberately a *view*, not a mirror of the server's carrier: only the two
/// fields every consumer needs, read leniently off the `Value` for the same
/// reason `classify_frame` reads its envelope that way — the server-side
/// struct carries fields this client has no use for (`timestamp`,
/// `state_version`), and a strict mirror would zero this plane the day one of
/// them changes shape.
#[derive(Debug, Clone)]
pub struct TopicEvent {
    pub topic: String,
    pub data: Value,
}

/// Classify one inbound text frame. Pure: no I/O, no shared state, one parse.
///
/// ## Why this does not go through `JsonRpcRequest` / `JsonRpcResponse`
///
/// It used to, and that was a total, silent outage of the event plane for every
/// client built on this crate.
///
/// Both of those structs carry a required `jsonrpc: String`. The gateway's
/// event wire form did not send one: `event_bus.rs::publish_frame` hand-built
/// `{"method": "stream.X", "params": {…}}` and `server/connection/forward.rs::event_wire_form`
/// forwards those bytes verbatim. So `serde_json::from_str::<JsonRpcRequest>`
/// failed with `missing field 'jsonrpc'` on **every** frame, and the caller
/// logged one `debug!` line and moved on. The CLI (`aleph watch`, `aleph ask`)
/// and the whole TUI share this file, so neither had ever received a single
/// `stream.*` frame from a real gateway — `aleph ask` parked forever on a run
/// that had already finished and printed nothing at all, `aleph watch` printed
/// its banner and nothing else. Measured side by side on one socket, a bare
/// `python websockets` client received every frame.
///
/// Two things were wrong and both are now fixed, because either one alone
/// leaves the class open:
///
/// 1. the server now builds that envelope with
///    `aleph_protocol::JsonRpcRequest::notification`, so what goes out is a
///    conformant JSON-RPC 2.0 notification and the two halves of the contract
///    are one type rather than two hand-written shapes; and
/// 2. this reads the three fields it actually needs off a `Value`, so the next
///    producer that forgets the version tag costs a warning line instead of
///    the entire event stream.
///
/// The guard against a repeat is `envelope_without_the_version_tag_still_yields_the_event`
/// below, next to the reconciliation test that feeds this function the exact
/// bytes the shared constructor emits.
fn classify_frame(text: &str) -> Inbound {
    let Ok(value) = serde_json::from_str::<Value>(text) else {
        return Inbound::Unrecognized;
    };
    classify_value(value)
}

fn response_id_key(id: &Value) -> Option<std::borrow::Cow<'_, str>> {
    match id {
        Value::String(s) => Some(std::borrow::Cow::Borrowed(s)),
        Value::Number(n) => Some(std::borrow::Cow::Owned(n.to_string())),
        _ => None,
    }
}

#[cfg(any(unix, windows))]
fn parse_desktop_reply(text: &str, requests: &RequestState) -> std::io::Result<Value> {
    local_ipc::parse_desktop_response(text, |id| {
        id.as_str().and_then(|id| requests.expected_reply(id))
    })
}

fn classify_value(value: Value) -> Inbound {
    // A JSON-RPC notification carries no id, and a response to a request this
    // client never sent is indistinguishable from one it did — so `null` is
    // "absent", not "an id whose value is null".
    let id = value.get("id").filter(|v| !v.is_null());

    // `method` is read first because it is the field only one of the two shapes
    // has. Branching on `id` first would classify a server-initiated *request*
    // (which has both) as a response, and answer it by resolving a pending
    // entry that does not exist — silently, since the map lookup simply misses.
    if let Some(method) = value.get("method").and_then(Value::as_str) {
        if let Some(id) = id {
            return Inbound::ServerRequest {
                method: method.to_string(),
                id: id.clone(),
            };
        }
        let Some(params) = value.get("params") else {
            return Inbound::UnhandledNotification {
                method: method.to_string(),
                loud: method.starts_with(STREAM_METHOD_PREFIX),
                reason: "notification carried no params".to_string(),
            };
        };
        if method == CHAT_ANSWER_TOPIC
            || params["type"] == "chat_answer"
            || params["topic"] == CHAT_ANSWER_TOPIC
        {
            if method == CHAT_ANSWER_TOPIC && params["type"] == "chat_answer" {
                if let Ok(StreamEvent::ChatAnswer {
                    session_key,
                    answer,
                }) = serde_json::from_value(params.clone())
                {
                    if answer.is_valid_for(&session_key) {
                        return Inbound::Event(Box::new(StreamEvent::ChatAnswer {
                            session_key,
                            answer,
                        }));
                    }
                }
            }
            return Inbound::UnhandledNotification {
                method: method.into(),
                loud: true,
                reason: "invalid chat answer".into(),
            };
        }
        // This connection-scoped snapshot belongs on the Panel topic plane,
        // where it cannot affect run transcript continuity or replay.
        if method == RUNNING_SET_TOPIC {
            return Inbound::Topic(TopicEvent {
                topic: method.to_owned(),
                data: params.clone(),
            });
        }
        if method == TOPIC_EVENT_METHOD {
            if let (Some(topic), Some(data)) = (
                params.get("topic").and_then(Value::as_str),
                params.get("data"),
            ) {
                return Inbound::Topic(TopicEvent {
                    topic: topic.to_string(),
                    data: data.clone(),
                });
            }
            return Inbound::UnhandledNotification {
                method: method.to_string(),
                loud: false,
                reason: "event notification without topic/data".to_string(),
            };
        }
        return match serde_json::from_value::<StreamEvent>(params.clone()) {
            Ok(event) => Inbound::Event(Box::new(event)),
            Err(e) => Inbound::UnhandledNotification {
                method: method.to_string(),
                loud: method.starts_with(STREAM_METHOD_PREFIX),
                reason: e.to_string(),
            },
        };
    }

    if let Some(id) = id {
        let Some(id) = response_id_key(id) else {
            // `next_id` produces decimal strings; nothing waits on other shapes.
            return Inbound::Unrecognized;
        };
        let id = id.into_owned();
        let result = match (value.get("error"), value.get("result")) {
            (Some(error), _) => Err(serde_json::from_value::<JsonRpcError>(error.clone())
                .unwrap_or_else(|e| JsonRpcError {
                    code: aleph_protocol::jsonrpc::INVALID_REQUEST,
                    message: format!("Invalid Request: malformed error object: {e}"),
                    data: Some(error.clone()),
                })),
            (None, Some(result)) => Ok(result.clone()),
            (None, None) => Err(JsonRpcError {
                code: aleph_protocol::jsonrpc::INVALID_REQUEST,
                message: "Invalid Request: missing both result and error".into(),
                data: None,
            }),
        };
        return Inbound::Response { id, result };
    }

    Inbound::Unrecognized
}

/// Method prefix every gateway stream frame carries
/// (`GatewayEventFrame::stream_method`).
const STREAM_METHOD_PREFIX: &str = "stream.";

/// Method every gateway topic notification carries
/// (`event_bus::TopicEvent::to_notification`).
const TOPIC_EVENT_METHOD: &str = "event";

/// Buffer for the claimed topic receiver. Topic frames are a lossy live layer
/// over snapshot RPCs (the same stance the server takes with its trace
/// mirror), so a slow or absent consumer costs frames, never the socket.
const RUNNING_SET_TOPIC: &str = "stream.running_set_changed";
const TOPIC_EVENT_BUFFER: usize = 256;

/// Observable transport continuity. Counters live outside the bounded event
/// channel so a full channel cannot hide the fact that recovery is required.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamContinuity {
    pub generation: u64,
    pub dropped_events: u64,
}

#[derive(Clone)]
pub enum ConnectionCredential {
    Device(DeviceCredential),
    OriginalDeviceToken(String),
    SharedToken(String),
}

/// WebSocket client for Aleph Gateway
pub struct AlephClient {
    delivery: Arc<EventDelivery>,
    id_counter: std::sync::atomic::AtomicU64,
    /// The unclaimed topic receiver, parked until a caller takes it via
    /// [`AlephClient::take_topic_events`]. Kept alive here on purpose: an
    /// unclaimed plane should cost dropped frames (buffer fills, `try_send`
    /// fails), not a closed-channel error path in the read loop.
    topic_events: std::sync::Mutex<Option<mpsc::Receiver<TopicEvent>>>,
    /// Original WebSocket endpoint, never set for a local IPC client.
    url: Option<String>,
    /// Server-assigned role from the most recent `connect` handshake.
    ///
    /// Behind a lock because there can be more than one handshake — see
    /// [`AlephClient::role`].
    role: Arc<std::sync::Mutex<String>>,
    /// Opt-in credential presented on every handshake (initial and reconnect).
    /// `None` for every pre-existing caller. After a bootstrap-ticket exchange
    /// the one-shot ticket is replaced by the issued device token, so a
    /// reconnect never replays a consumed ticket.
    credential: Arc<std::sync::Mutex<Option<ConnectionCredential>>>,
    /// The identity the Gateway reported for the credential on the most recent
    /// handshake. Cleared on every handshake first, set only when the response
    /// proves the credential path (see [`AlephClient::verified_identity`]).
    identity: Arc<std::sync::Mutex<Option<VerifiedIdentity>>>,
    /// The opaque per-user subject from a Desktop IPC `system.hello`. Set once:
    /// an IPC connection is never reconnected in place.
    hello_subject: std::sync::OnceLock<String>,
    hello_live_events: std::sync::OnceLock<bool>,
    hello_workspace_tray: std::sync::OnceLock<bool>,
    remote_hello: Option<aleph_protocol::system_hello::HelloParams>,
    hello_first_ai_required: std::sync::atomic::AtomicBool,
    /// Keep concurrent reconnect attempts from each installing a candidate.
    reconnect_lock: Mutex<()>,
}

impl AlephClient {
    /// Connect to Aleph Gateway and complete the `connect` handshake.
    ///
    /// The handshake is not optional and is deliberately not a separate public
    /// step: the gateway enforces that the first frame on a connection is
    /// `connect` and *closes the socket* otherwise (`server::connection::handle_connection`), so a
    /// client that skipped it could never issue a single working call. Folding
    /// it in here means a caller cannot hold an un-handshaken `AlephClient` —
    /// twenty of twenty-eight CLI command modules used to skip it because the
    /// two steps were separable, and every one of their subcommands was dead
    /// against a live server.
    pub async fn connect(
        url: &str,
        config: &CliConfig,
    ) -> CliResult<(Self, mpsc::Receiver<StreamEvent>)> {
        let (client, events) = Self::open(url, config).await?;
        let socket = client.socket();
        client.finish_handshake(&socket, config).await?;
        Ok((client, events))
    }

    /// [`Self::connect`], presenting `credential` in the handshake.
    ///
    /// The credential is refused before any socket is opened unless the
    /// transport protects it (`wss://`, or `ws://` to a loopback host). The
    /// handshake then fails closed unless the Gateway's response proves the
    /// credential path: `authorized: true` plus a server-reported `device_id`
    /// (a bootstrap exchange must also return the issued `device_token`). A
    /// client-asserted device id is never accepted as proof. The credential is
    /// retained in memory and re-presented by [`Self::reconnect`].
    pub async fn connect_with_credential(
        url: &str,
        config: &CliConfig,
        credential: DeviceCredential,
    ) -> CliResult<(Self, mpsc::Receiver<StreamEvent>)> {
        Self::connect_authenticated(url, config, ConnectionCredential::Device(credential), None)
            .await
    }

    /// Connect with only a long-lived device token, exactly as the original
    /// Tauri Panel did. The token identifies the device; the Gateway's response
    /// supplies the identity that a later reconnect verifies.
    pub async fn connect_with_device_token(
        url: &str,
        config: &CliConfig,
        token: String,
    ) -> CliResult<(Self, mpsc::Receiver<StreamEvent>)> {
        Self::connect_authenticated(
            url,
            config,
            ConnectionCredential::OriginalDeviceToken(token),
            None,
        )
        .await
    }

    /// Connect with the legacy shared Gateway token used by the original
    /// Tauri Panel token wall. Unlike a paired-device credential, this path
    /// requires only the server's authorization verdict, not a device ID.
    pub async fn connect_with_shared_token(
        url: &str,
        config: &CliConfig,
        token: String,
    ) -> CliResult<(Self, mpsc::Receiver<StreamEvent>)> {
        Self::connect_authenticated(url, config, ConnectionCredential::SharedToken(token), None)
            .await
    }

    /// Opt into the workspace extension of the existing device handshake.
    pub async fn connect_remote_panel(
        url: &str,
        config: &CliConfig,
        credential: ConnectionCredential,
        mut hello: aleph_protocol::system_hello::HelloParams,
    ) -> CliResult<(Self, mpsc::Receiver<StreamEvent>)> {
        // Device authentication shares the desktop offer, but lacks managed review authority.
        hello
            .features
            .retain(|feature| *feature != Feature::WorkspaceDesignReviewV1);
        let hello = (!matches!(credential, ConnectionCredential::SharedToken(_))).then_some(hello);
        Self::connect_authenticated(url, config, credential, hello).await
    }

    async fn connect_authenticated(
        url: &str,
        config: &CliConfig,
        credential: ConnectionCredential,
        hello: Option<aleph_protocol::system_hello::HelloParams>,
    ) -> CliResult<(Self, mpsc::Receiver<StreamEvent>)> {
        match &credential {
            ConnectionCredential::OriginalDeviceToken(token) if token.trim().is_empty() => {
                return Err(CliError::Config("device token is empty".into()));
            }
            ConnectionCredential::SharedToken(token) if token.trim().is_empty() => {
                return Err(CliError::Config("shared Gateway token is empty".into()));
            }
            _ => {}
        }
        ensure_credential_transport(url)?;
        let (mut client, events) = Self::open(url, config).await?;
        client.remote_hello = hello;
        *client.credential.lock().unwrap_or_else(|e| e.into_inner()) = Some(credential);
        let socket = client.socket();
        client.finish_handshake(&socket, config).await?;
        Ok((client, events))
    }

    /// Open an OS-authenticated local IPC connection. No network fallback or
    /// device credential is used. A retired IPC connection must be reopened explicitly.
    pub async fn connect_local(
        endpoint: &std::path::Path,
        hello: &aleph_protocol::system_hello::HelloParams,
    ) -> CliResult<(Self, mpsc::Receiver<StreamEvent>)> {
        Self::connect_local_checked(endpoint, None, hello).await
    }

    /// Open Desktop IPC for a process discovered and verified by the local host.
    pub async fn connect_local_for_pid(
        endpoint: &std::path::Path,
        expected_pid: u32,
        hello: &aleph_protocol::system_hello::HelloParams,
    ) -> CliResult<(Self, mpsc::Receiver<StreamEvent>)> {
        Self::connect_local_checked(endpoint, Some(expected_pid), hello).await
    }

    async fn connect_local_checked(
        endpoint: &std::path::Path,
        expected_pid: Option<u32>,
        hello: &aleph_protocol::system_hello::HelloParams,
    ) -> CliResult<(Self, mpsc::Receiver<StreamEvent>)> {
        #[cfg(not(any(unix, windows)))]
        let _ = (endpoint, expected_pid, hello);
        #[cfg(any(unix, windows))]
        if local_ipc::AVAILABLE {
            return tokio::time::timeout(
                local_ipc::HELLO_TIMEOUT,
                Self::open_local(endpoint, expected_pid, hello),
            )
            .await
            .map_err(|_| CliError::Timeout("IPC handshake timed out".into()))?;
        }
        Err(CliError::Connection(
            "Desktop IPC is unavailable on this platform".into(),
        ))
    }

    #[cfg(any(unix, windows))]
    async fn open_local(
        endpoint: &std::path::Path,
        expected_pid: Option<u32>,
        hello: &aleph_protocol::system_hello::HelloParams,
    ) -> CliResult<(Self, mpsc::Receiver<StreamEvent>)> {
        use aleph_protocol::system_hello::HelloResult;

        #[cfg(unix)]
        let (read, write) = local_ipc::unix::connect_for_pid(endpoint, expected_pid)
            .await?
            .into_split();
        #[cfg(windows)]
        let (read, write) =
            tokio::io::split(local_ipc::windows::connect_for_pid(endpoint, expected_pid).await?);
        let socket = Socket::new(SocketWriter::Local(write), None);
        let live_events = hello.features.contains(&Feature::LiveEvents);
        let (grant_tx, chat_grant) = tokio::sync::oneshot::channel();
        let (client, events) = Self::with_socket(
            None,
            socket.clone(),
            SocketReader::Local {
                read,
                live_events,
                chat_grant,
            },
        );
        let result: HelloResult = client
            .request(
                &socket,
                "system.hello",
                Some(hello),
                local_ipc::HELLO_TIMEOUT,
                true,
            )
            .await?;
        if result.protocol.major != hello.protocol.major
            || result.protocol.minor > hello.protocol.minor
            || result.connection_id.trim().is_empty()
            || result.server.name.trim().is_empty()
            || result.server.version.trim().is_empty()
            || !valid_feature_grant(&hello.features, &result.features)
            || !result.features.iter().all(|feature| {
                matches!(
                    feature,
                    Feature::LiveEvents
                        | Feature::ChatTranscript
                        | Feature::WorkspaceTray
                        | Feature::DesktopLongHistory
                        | Feature::WorkspaceV1
                        | Feature::WorkspaceSheetV1
                        | Feature::WorkspaceDesignV1
                        | Feature::WorkspaceDesignReviewV1
                        | Feature::WorkspaceDocumentV1
                        | Feature::WorkspaceCatalogV1
                        | Feature::WorkspaceCatalogV2
                        | Feature::WorkspaceSelectionV2
                        | Feature::WorkspaceSelectionV3
                        | Feature::WorkspaceSelectionV4
                        | Feature::WorkspaceAppsV1
                        | Feature::WorkspaceTradeV1
                        | Feature::WorkspaceTradeTimeV1
                )
            })
            || result.limits.max_message_bytes != u64::from(local_ipc::MAX_FRAME_BYTES)
            || !(1..=local_ipc::MAX_INFLIGHT).contains(&result.limits.max_inflight_requests)
        {
            return Err(CliError::Connection(
                "Invalid Desktop IPC hello result".into(),
            ));
        }
        if !socket
            .requests
            .mark_ready_with_limit(result.limits.max_inflight_requests as usize)
        {
            return Err(CliError::Disconnected("IPC closed during handshake".into()));
        }
        let live_events = result.features.contains(&Feature::LiveEvents);
        let _ = client.hello_live_events.set(live_events);
        let _ = socket
            .hello_workspace_v1
            .set(result.features.contains(&Feature::WorkspaceV1));
        let _ = socket
            .hello_workspace_selection_v2
            .set(result.features.contains(&Feature::WorkspaceSelectionV2));
        let _ = socket.hello_workspace_selection_v4.set(
            aleph_protocol::system_hello::admits_selection_v4(&result.features),
        );
        let _ = socket.hello_workspace_apps_v1.set(
            aleph_protocol::system_hello::admits_workspace_apps(&result.features),
        );
        let _ = socket
            .hello_workspace_selection_v3
            .set(WorkspaceSelectionV3::from_features(&result.features));
        let _ = socket
            .hello_workspace_design_review_v1
            .set(result.features.contains(&Feature::WorkspaceDesignReviewV1));
        let transcript = live_events && result.features.contains(&Feature::ChatTranscript);
        let _ = socket.hello_chat_answer.set(
            transcript
                && result.features.contains(&Feature::WorkspaceV1)
                && result.features.contains(&Feature::WorkspaceCatalogV2),
        );
        let _ = grant_tx.send(transcript);
        let _ = client
            .hello_workspace_tray
            .set(result.features.contains(&Feature::WorkspaceTray));
        client.hello_first_ai_required.store(
            result.first_ai_required,
            std::sync::atomic::Ordering::Release,
        );
        if let Some(subject) = result.subject {
            let _ = client.hello_subject.set(subject);
        }
        Ok((client, events))
    }

    /// The identity the Gateway reported for this connection's credential, as
    /// of the most recent handshake. `None` when no credential was presented,
    /// or the handshake did not prove one. Server-derived, never client-asserted.
    #[must_use]
    pub fn verified_identity(&self) -> Option<VerifiedIdentity> {
        self.identity
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// The credential this client may persist, as an in-memory clone.
    ///
    /// `Some` only when the credential is a long-lived device token the
    /// Gateway has verified on the most recent handshake (`verified_identity`
    /// names the same device). After a bootstrap-ticket exchange this is the
    /// issued device token, never the consumed ticket; while a ticket is still
    /// held (no successful exchange) it is `None`. Hand the result to
    /// [`crate::DeviceCredentialStore::save`] — never to config or logs.
    #[must_use]
    pub fn credential_for_persistence(&self) -> Option<DeviceCredential> {
        let credential = self
            .credential
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()?;
        let ConnectionCredential::Device(credential) = credential else {
            return None;
        };
        credential.persistable_parts()?;
        let identity = self.verified_identity()?;
        (identity.device_id == credential.device_id()).then_some(credential)
    }

    /// Rebuild the socket under this client, keeping every handle its callers
    /// already hold.
    ///
    /// The caller's `Receiver` is not replaced: a fresh read loop is spawned
    /// onto the SAME `event_tx`, so a client that has been selecting on that
    /// receiver since launch keeps receiving and nothing downstream learns the
    /// socket changed. `write`, `pending` and `connected` are shared through
    /// `Arc`, so this takes `&self` and every outstanding `&AlephClient`
    /// borrow stays valid.
    ///
    /// # What this deliberately does NOT do
    ///
    /// It does not retry, back off, or schedule itself. One attempt; the caller
    /// decides whether there is another. A client that reconnected on its own
    /// would do it invisibly, and the invisible kind is the dangerous kind: a
    /// long-lived UI reconciled state against the connection that died — which
    /// run is in flight, which conversation is live — and coming back without
    /// re-asking leaves it adjudicating on a baseline from a connection that no
    /// longer exists. Whoever owns that state has to learn the socket came
    /// back, so the policy is theirs and only the mechanism is here.
    ///
    /// # Ordering
    ///
    /// `connected` stays false throughout, and that is the mutual exclusion: a
    /// concurrent `call` reads it and fails fast, so nothing but the handshake
    /// can reach a socket the gateway has not accepted yet — it answers a
    /// non-`connect` first frame by closing the connection, which would take
    /// this attempt down with it. The flag goes true only once the handshake
    /// has been answered.
    ///
    /// # Errors
    ///
    /// The socket could not be opened within `RECONNECT_TIMEOUT`, TLS
    /// negotiation failed, or the handshake was refused. The client is left
    /// disconnected and the caller may try again.
    pub async fn reconnect(&self, config: &CliConfig) -> CliResult<()> {
        // Serialise the entire reconnect critical section: the previous
        // version checked `is_connected()` and then opened the socket in two
        // separate steps, letting two concurrent callers each pass the check
        // and install a fresh read loop. Holding the lock through the whole
        // sequence keeps `is_connected()` and the socket swap atomic with
        // respect to other reconnect callers.
        let url = self.url.as_deref().ok_or_else(|| {
            CliError::Connection("Reopen a Desktop IPC connection explicitly".into())
        })?;
        let _guard = self.reconnect_lock.lock().await;
        if self.is_connected() {
            return Ok(());
        }

        // Opened BEFORE anything shared is touched, and under a deadline: a
        // failure here has to leave the client exactly as it found it rather
        // than half-swapped, and a black-holed TCP connect that never returns
        // would strand the caller's one attempt forever — it is waiting on this
        // future to decide whether to try again.
        let connector = tls::connector_for(url, config.ca_cert.as_deref())?;
        let (ws_stream, _) = tokio::time::timeout(
            RECONNECT_TIMEOUT,
            connect_async_tls_with_config(url, None, false, connector),
        )
        .await
        .map_err(|_| {
            CliError::Connection(format!(
                "timed out after {}s reconnecting to {}",
                RECONNECT_TIMEOUT.as_secs(),
                url
            ))
        })?
        .map_err(|e| CliError::Connection(e.to_string()))?;

        let (socket, read) = Socket::split(ws_stream);
        {
            let mut current = self.delivery.current();
            current.socket.stop();
            current.socket = socket.clone();
            current.continuity.generation += 1;
        }
        self.spawn_reader(read, socket.clone());
        if let Err(error) = self.finish_handshake(&socket, config).await {
            let _ = socket.close().await;
            return Err(error);
        }
        info!("Reconnected to {}", url);
        Ok(())
    }

    /// Open the socket and spawn the read loop, without handshaking.
    async fn open(url: &str, config: &CliConfig) -> CliResult<(Self, mpsc::Receiver<StreamEvent>)> {
        info!("Connecting to {}", url);

        let connector = tls::connector_for(url, config.ca_cert.as_deref())?;
        let (ws_stream, _) = connect_async_tls_with_config(url, None, false, connector)
            .await
            .map_err(|e| CliError::Connection(e.to_string()))?;

        let (socket, read) = Socket::split(ws_stream);
        Ok(Self::with_socket(Some(url.to_string()), socket, read))
    }

    fn with_socket(
        url: Option<String>,
        socket: Arc<Socket>,
        read: SocketReader,
    ) -> (Self, mpsc::Receiver<StreamEvent>) {
        let (event_tx, event_rx) = mpsc::channel(100);
        let (topic_tx, topic_rx) = mpsc::channel(TOPIC_EVENT_BUFFER);
        let client = Self {
            delivery: Arc::new(EventDelivery {
                current: std::sync::Mutex::new(CurrentSocket {
                    socket: socket.clone(),
                    continuity: StreamContinuity {
                        generation: 0,
                        dropped_events: 0,
                    },
                }),
                stream: event_tx,
                topic: topic_tx,
            }),
            id_counter: std::sync::atomic::AtomicU64::new(1),
            topic_events: std::sync::Mutex::new(Some(topic_rx)),
            url,
            role: Arc::new(std::sync::Mutex::new(String::new())),
            credential: Arc::new(std::sync::Mutex::new(None)),
            identity: Arc::new(std::sync::Mutex::new(None)),
            hello_subject: std::sync::OnceLock::new(),
            hello_live_events: std::sync::OnceLock::new(),
            hello_workspace_tray: std::sync::OnceLock::new(),
            remote_hello: None,
            hello_first_ai_required: std::sync::atomic::AtomicBool::new(false),
            reconnect_lock: Mutex::new(()),
        };
        client.spawn_reader(read, socket);
        (client, event_rx)
    }

    fn socket(&self) -> Arc<Socket> {
        self.delivery.current().socket.clone()
    }

    fn spawn_reader(&self, read: SocketReader, socket: Arc<Socket>) {
        let delivery = Arc::downgrade(&self.delivery);
        tokio::spawn(async move {
            tokio::select! {
                biased;
                () = socket.stopped() => {}
                () = Self::read_loop(read, &socket, &delivery) => {}
            }
            // EOF and local retirement both release the writer. Signal first
            // so a send holding the writer can stop even if its peer is stalled.
            socket.stop();
            socket.write.lock().await.take();
        });
    }

    async fn read_loop(read: SocketReader, socket: &Arc<Socket>, delivery: &Weak<EventDelivery>) {
        let mut read = match read {
            SocketReader::WebSocket(read) => read,
            #[cfg(any(unix, windows))]
            SocketReader::Local {
                mut read,
                live_events,
                mut chat_grant,
            } => {
                let mut received_response = false;
                let mut chat_allowed = None;
                loop {
                    let text = match local_ipc::read_frame(&mut read).await {
                        Ok(Some(text)) => text,
                        // A clean IPC EOF has no close code and cannot prove network loss.
                        Ok(None) => break,
                        Err(error) => {
                            socket.requests.retire(transport_error(&error));
                            break;
                        }
                    };
                    let Ok(value) = parse_desktop_reply(&text, &socket.requests) else {
                        break;
                    };
                    // With `live_events`, an id-less notification takes the
                    // same classification and delivery as on a WebSocket.
                    // Reverse RPCs (a method WITH an id) stay refused.
                    if live_events
                        && value.get("jsonrpc").and_then(Value::as_str) == Some("2.0")
                        && value.get("method").is_some()
                        && value.get("id").is_none()
                    {
                        let method = value.get("method").and_then(Value::as_str);
                        let params = value.get("params");
                        let tool_type = params.and_then(|p| p.get("type")).and_then(Value::as_str);
                        let topic = params.and_then(|p| p.get("topic")).and_then(Value::as_str);
                        let answer = method == Some(CHAT_ANSWER_TOPIC);
                        if answer
                            || method == Some("stream.chat_tool")
                            || tool_type == Some("chat_tool")
                            || (method == Some(TOPIC_EVENT_METHOD)
                                && topic == Some("stream.chat_tool"))
                        {
                            if !received_response || (!answer && method != Some("stream.chat_tool"))
                            {
                                continue;
                            }
                            // A frame can follow the hello response before the
                            // caller has finished validating its feature grant.
                            if chat_allowed.is_none() {
                                chat_allowed = Some((&mut chat_grant).await.unwrap_or(false));
                            }
                            if chat_allowed != Some(true) {
                                continue;
                            }
                        }
                        let Some(delivery) = delivery.upgrade() else {
                            break;
                        };
                        Self::handle_message(&text, socket, &delivery).await;
                        continue;
                    }
                    // Otherwise only responses are admitted.
                    if value.get("jsonrpc").and_then(Value::as_str) != Some("2.0")
                        || value.get("method").is_some()
                        || value.get("result").is_some() == value.get("error").is_some()
                    {
                        break;
                    }
                    let Inbound::Response { id, result } = classify_value(value) else {
                        break;
                    };
                    received_response = true;
                    socket.requests.resolve(&id, result);
                }
                return;
            }
        };
        while let Some(msg) = read.next().await {
            match msg {
                Ok(Message::Text(text)) => {
                    let Some(delivery) = delivery.upgrade() else {
                        break;
                    };
                    Self::handle_message(&text, socket, &delivery).await;
                }
                Ok(Message::Close(_)) => {
                    info!("Server closed connection");
                    break;
                }
                Err(error) => {
                    use tokio_tungstenite::tungstenite::{error::ProtocolError, Error};
                    let interrupted = match &error {
                        Error::Protocol(ProtocolError::ResetWithoutClosingHandshake) => true,
                        Error::Io(error) => transport_error(error),
                        _ => false,
                    };
                    socket.requests.retire(interrupted);
                    error!("WebSocket error: {error}");
                    break;
                }
                // Tungstenite handles ping/pong.
                _ => {}
            }
        }
    }

    /// Handle incoming message
    async fn handle_message(text: &str, socket: &Arc<Socket>, delivery: &EventDelivery) {
        // Never log raw frames: connect responses can carry a device token.
        debug!(bytes = text.len(), "Received message");

        match classify_frame(text) {
            Inbound::Response { id, result } => socket.requests.resolve(&id, result),
            Inbound::ServerRequest { method, id } => {
                Self::handle_server_request(&method, id, socket).await;
            }
            Inbound::Event(event) => {
                // Legacy WebSocket never negotiates the V1 transcript feed.
                if matches!(&*event, StreamEvent::ChatAnswer { .. })
                    && socket.hello_chat_answer.get() != Some(&true)
                {
                    return;
                }
                // Backpressure on a UI must not block RPC responses.
                let dropped = delivery.with_current(socket, |continuity| {
                    let dropped = delivery.stream.try_send(*event).is_err();
                    continuity.dropped_events += u64::from(dropped);
                    dropped
                });
                if dropped == Some(true) {
                    warn!("dropping stream event: consumer fell behind, connection stays live");
                }
            }
            Inbound::Topic(event) => {
                delivery.with_current(socket, |continuity| {
                    let needs_recovery = matches!(
                        event.topic.as_str(),
                        RUNNING_SET_TOPIC | aleph_protocol::plan::PLAN_CHANGED_TOPIC
                    );
                    if let Err(mpsc::error::TrySendError::Full(_)) = delivery.topic.try_send(event)
                    {
                        continuity.dropped_events += u64::from(needs_recovery);
                    }
                });
            }
            Inbound::UnhandledNotification {
                method,
                loud,
                reason,
            } => {
                if loud {
                    // Stream decoding failure is loss; unknown topic families are not.
                    if delivery
                        .with_current(socket, |continuity| continuity.dropped_events += 1)
                        .is_some()
                    {
                        warn!(%method, error = %reason, "dropped a stream frame this client could not decode");
                    }
                } else {
                    debug!(%method, error = %reason, "ignoring notification");
                }
            }
            Inbound::Unrecognized => debug!("Message is not a JSON-RPC frame, ignoring"),
        }
    }

    /// Reverse RPC replies use the socket that received the server request.
    async fn handle_server_request(method: &str, id: Value, socket: &Socket) {
        warn!(%method, "Unknown method from Server");
        let rpc_response = JsonRpcResponse::error(id, JsonRpcError::method_not_found(method));
        match serde_json::to_string(&rpc_response) {
            Ok(json) => {
                if let Err(error) = socket.send_text(json).await {
                    error!("Failed to send response: {error}");
                }
            }
            Err(error) => error!("Failed to serialize response: {error}"),
        }
    }

    /// Claim the topic-notification receiver — the `{"method":"event"}` plane
    /// (`run.subagent_tree`, kanban topics, …) that this client used to drop
    /// on the floor with a `debug!` line.
    ///
    /// One claimant per client: the first call returns the receiver, every
    /// later call `None`. The receiver survives [`AlephClient::reconnect`]
    /// (each replacement read loop is handed the same sender). Unclaimed or
    /// lagging, the plane degrades by dropping frames (see `TOPIC_EVENT_BUFFER`)
    /// — consumers own their own cold-start snapshot RPC and treat topics as
    /// live deltas over it.
    pub fn take_topic_events(&self) -> Option<mpsc::Receiver<TopicEvent>> {
        self.topic_events
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
    }

    /// Snapshot transport continuity without waiting on the event queue.
    #[must_use]
    pub fn stream_continuity(&self) -> StreamContinuity {
        self.delivery.current().continuity
    }

    /// Generate next request ID
    fn next_id(&self) -> String {
        let id = self
            .id_counter
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        id.to_string()
    }

    /// Send a JSON-RPC request and wait for response
    pub async fn call<P: Serialize, R: DeserializeOwned>(
        &self,
        method: &str,
        params: Option<P>,
    ) -> CliResult<R> {
        self.call_with_timeout(method, params, Duration::from_secs(30))
            .await
    }

    /// Send a JSON-RPC request with custom timeout.
    ///
    /// Refuses before sending when the socket is known dead, so a caller gets
    /// an immediate `Disconnected` instead of waiting out `timeout` for a
    /// response that can never arrive.
    ///
    /// The request takes one socket before it serializes or waits for the
    /// writer. Reconnect cannot move an in-flight request to another socket.
    pub async fn call_with_timeout<P: Serialize, R: DeserializeOwned>(
        &self,
        method: &str,
        params: Option<P>,
        timeout: Duration,
    ) -> CliResult<R> {
        let socket = self.socket();
        if !socket.requests.is_ready() {
            return Err(CliError::Disconnected("Connection closed by peer".into()));
        }
        self.request(&socket, method, params, timeout, false).await
    }

    async fn request<P: Serialize, R: DeserializeOwned>(
        &self,
        socket: &Socket,
        method: &str,
        params: Option<P>,
        timeout: Duration,
        during_handshake: bool,
    ) -> CliResult<R> {
        let id = self.next_id();
        let params = params.map(serde_json::to_value).transpose()?;
        let value = self
            .request_value(socket, id, method, params, timeout, during_handshake)
            .await?;
        Ok(serde_json::from_value(value)?)
    }

    async fn request_value(
        &self,
        socket: &Socket,
        id: String,
        method: &str,
        params: Option<Value>,
        timeout: Duration,
        during_handshake: bool,
    ) -> CliResult<Value> {
        let request = JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            method: method.to_string(),
            params,
            id: Some(Value::String(id.clone())),
        };

        // Serialise BEFORE registering the pending entry: a serde failure
        // here used to leak the oneshot sender (registered next) for the
        // lifetime of the client because the `?` returned while the entry
        // was still in the map.
        let json = serde_json::to_string(&request)?;
        // Never log the serialised request: `connect` params carry
        // `device_token` / `bootstrap_ticket`. Method + id + size suffice.
        debug!(method = %method, id = %id, bytes = json.len(), "Sending request");

        let mut pending = socket.requests.reserve(id, method, during_handshake)?;
        socket.send_text(json).await?;
        if socket.retain_sent_requests {
            pending.retain_until_reply();
        }
        // Disconnect after sending has unknown business outcome. Do not resend.
        pending.wait(timeout).await?.map_err(|error| CliError::Rpc {
            code: error.code,
            message: error.message,
            data: error.data,
        })
    }

    async fn finish_handshake(&self, socket: &Socket, config: &CliConfig) -> CliResult<()> {
        let mut stop_on_drop = StopSocketOnDrop(Some(socket));
        self.set_role(self.handshake(socket, config).await?);
        if !socket.requests.mark_ready() {
            return Err(CliError::Disconnected(
                "Connection closed during handshake".into(),
            ));
        }
        stop_on_drop.0 = None;
        Ok(())
    }

    /// Perform the `connect` handshake with the server.
    ///
    /// By default `connect` carries no credential — it only declares a surface
    /// identity (`device_name`) and receives the session baseline back: `{ role,
    /// state_version, keepalive }`. No token is minted, stored, or replayed.
    /// Only a client built through [`Self::connect_with_credential`] adds a
    /// [`DeviceCredential`]; the response must then prove the credential path
    /// or the handshake fails closed.
    ///
    /// Credential-less is sufficient on loopback, which the gateway resolves to
    /// `operator` when no credential is presented, and it is the reason a
    /// credential-less client cannot reach a REMOTE gateway: a non-loopback
    /// connection is walled until it presents a device token, a bootstrap
    /// ticket, or the shared gateway token. The role the
    /// server returns is latched into [`Self::role`] either way, so a walled
    /// connection reports what it actually got rather than assuming operator.
    ///
    /// Private on purpose — see [`Self::connect`].
    async fn handshake(&self, socket: &Socket, config: &CliConfig) -> CliResult<String> {
        #[derive(serde::Deserialize)]
        struct ConnectResult {
            #[serde(default)]
            role: String,
            #[serde(default)]
            authorized: Option<bool>,
            #[serde(default)]
            device_id: Option<String>,
            #[serde(default)]
            user_id: Option<String>,
            #[serde(default)]
            device_token: Option<String>,
            #[serde(default)]
            workspace_hello: Option<Value>,
        }

        // Whatever an earlier handshake proved says nothing about this socket.
        self.identity
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        let credential = self
            .credential
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();

        let mut params = build_connect_params(&config.device_name, credential.as_ref());
        if let Some(hello) = &self.remote_hello {
            params.insert("workspace_hello".into(), serde_json::to_value(hello)?);
        }

        // Only the handshake can send before the socket is Ready.
        let result: ConnectResult = self
            .request(
                socket,
                "connect",
                Some(Value::Object(params)),
                Duration::from_secs(30),
                true,
            )
            .await?;

        if let Some(credential) = credential {
            match credential {
                ConnectionCredential::Device(credential) => {
                    // Fail closed: a credential was presented, so the response must
                    // prove the Gateway took the credential path. A loopback gateway
                    // that ignored it would still answer `authorized: true` with the
                    // operator role; the server-reported `device_id` is what tells the
                    // two apart, and it must be the device this credential was minted
                    // for (a client-asserted id is not proof).
                    let verified = verify_credential_response(
                        &credential,
                        result.authorized,
                        result.device_id,
                        result.user_id,
                        result.device_token.as_deref(),
                    )?;
                    if credential.is_bootstrap_ticket() {
                        // `verify_credential_response` guaranteed a token. The ticket is
                        // one-shot and now spent; swap in the issued token (memory only)
                        // so reconnects authenticate without replaying it.
                        if let Some(token) = result.device_token {
                            *self.credential.lock().unwrap_or_else(|e| e.into_inner()) =
                                Some(ConnectionCredential::Device(
                                    DeviceCredential::device_token(&verified.device_id, token)?,
                                ));
                        }
                    }
                    *self.identity.lock().unwrap_or_else(|e| e.into_inner()) = Some(verified);
                }
                ConnectionCredential::OriginalDeviceToken(token) => {
                    let verified = verify_original_device_token_response(
                        result.authorized,
                        result.device_id,
                        result.user_id,
                    )?;
                    let bound = DeviceCredential::device_token(&verified.device_id, token)?;
                    *self.credential.lock().unwrap_or_else(|e| e.into_inner()) =
                        Some(ConnectionCredential::Device(bound));
                    *self.identity.lock().unwrap_or_else(|e| e.into_inner()) = Some(verified);
                }
                ConnectionCredential::SharedToken(_) => {
                    verify_shared_token_response(result.authorized)?;
                }
            }
        }
        if let Some(request) = &self.remote_hello {
            use aleph_protocol::system_hello::HelloResult;
            // Missing or malformed extensions must not lose a newly issued device token.
            let verified = self
                .verified_identity()
                .and_then(|identity| identity.user_id)
                .is_some_and(|user| !user.trim().is_empty());
            let granted = result
                .workspace_hello
                .and_then(|value| serde_json::from_value::<HelloResult>(value).ok())
                .filter(|hello| {
                    verified
                        && hello.protocol.major == request.protocol.major
                        && hello.protocol.minor <= request.protocol.minor
                        && !hello.connection_id.trim().is_empty()
                        && hello.features.contains(&Feature::WorkspaceV1)
                        && valid_feature_grant(&request.features, &hello.features)
                });
            let _ = socket.hello_workspace_v1.set(granted.is_some());
            if let Some(hello) = &granted {
                if !hello.server.name.trim().is_empty()
                    && !hello.server.version.trim().is_empty()
                    && hello.limits.max_message_bytes > 0
                    && hello.limits.max_inflight_requests > 0
                {
                    let _ = socket.hello_workspace_selection_v4.set(
                        aleph_protocol::system_hello::admits_selection_v4(&hello.features),
                    );
                    let _ = socket.hello_workspace_apps_v1.set(
                        aleph_protocol::system_hello::admits_workspace_apps(&hello.features),
                    );
                    let _ = socket
                        .hello_workspace_selection_v3
                        .set(WorkspaceSelectionV3::from_features(&hello.features));
                }
            }
            let _ = socket.hello_workspace_selection_v2.set(
                granted
                    .is_some_and(|hello| hello.features.contains(&Feature::WorkspaceSelectionV2)),
            );
        }
        Ok(result.role)
    }

    /// The server-assigned role, as of the most recent handshake.
    ///
    /// `"operator"` on loopback; surfaced so `aleph connect` reports what the
    /// server actually granted rather than what the client hoped for.
    ///
    /// Behind a lock rather than latched into a plain field, because
    /// [`Self::reconnect`] handshakes again: a value latched at first connect
    /// would go on reporting what a socket that no longer exists was granted,
    /// and a reconnect is exactly when the answer can differ (a gateway
    /// restarted with a different posture, or a connection that came back
    /// walled). Both handshake paths write it through `Self::set_role`, so
    /// there is one writer and no second copy to disagree.
    #[must_use]
    pub fn role(&self) -> String {
        self.role.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Record what a handshake just granted.
    fn set_role(&self, role: String) {
        *self.role.lock().unwrap_or_else(|e| e.into_inner()) = role;
    }

    /// The opaque per-user subject the Gateway reported in a Desktop IPC
    /// `system.hello`. `None` for a WebSocket client, or when the Gateway has
    /// no shared-token secret to derive one from.
    #[must_use]
    pub fn hello_subject(&self) -> Option<String> {
        self.hello_subject.get().cloned()
    }

    pub fn hello_live_events(&self) -> bool {
        self.hello_live_events.get().copied().unwrap_or(false)
    }

    pub fn hello_workspace_v1(&self) -> Option<bool> {
        self.socket().hello_workspace_v1.get().copied()
    }

    /// Review is restricted to the current, ready Desktop IPC connection.
    pub fn hello_workspace_design_review_v1(&self) -> bool {
        let socket = self.socket();
        socket
            .requests
            .with_ready(|| socket.hello_workspace_design_review_v1.get() == Some(&true))
            .unwrap_or(false)
    }

    /// Only the current socket's validated hello can grant line selections.
    pub fn hello_workspace_selection_v2(&self) -> bool {
        self.socket()
            .hello_workspace_selection_v2
            .get()
            .copied()
            .unwrap_or(false)
    }

    pub fn hello_workspace_selection_v3(&self) -> WorkspaceSelectionV3 {
        let socket = self.socket();
        socket
            .requests
            .with_ready(|| socket.hello_workspace_selection_v3.get().copied())
            .flatten()
            .unwrap_or_default()
    }

    pub fn hello_workspace_selection_v4(&self) -> bool {
        let socket = self.socket();
        socket
            .requests
            .with_ready(|| socket.hello_workspace_selection_v4.get().copied())
            .flatten()
            .unwrap_or_default()
    }

    pub fn hello_workspace_apps_v1(&self) -> bool {
        let socket = self.socket();
        socket
            .requests
            .with_ready(|| socket.hello_workspace_apps_v1.get().copied())
            .flatten()
            .unwrap_or_default()
    }

    pub fn hello_first_ai_required(&self) -> bool {
        self.hello_first_ai_required
            .load(std::sync::atomic::Ordering::Acquire)
    }

    pub fn finish_first_ai(&self) {
        self.hello_first_ai_required
            .store(false, std::sync::atomic::Ordering::Release);
    }

    pub fn hello_workspace_tray(&self) -> bool {
        self.hello_workspace_tray.get().copied().unwrap_or(false)
    }

    /// Whether the current socket is live and has completed its handshake.
    pub fn is_connected(&self) -> bool {
        self.socket().requests.is_ready()
    }

    /// True only for an unexpected transport loss of this socket after handshake.
    pub fn transport_interrupted(&self) -> bool {
        self.socket().requests.transport_interrupted()
    }

    /// Run a short, synchronous side effect only while this Desktop IPC
    /// socket is Ready, ordered against that socket's logical retirement.
    /// Returns `None` for WebSocket, unready or retired connections.
    ///
    /// The action runs under the request-state lock, never the socket
    /// selection or writer lock. It must not call back into the client,
    /// take locks used by client callers, or wait for I/O or async work.
    pub fn with_ready_local_connection<T>(&self, action: impl FnOnce() -> T) -> Option<T> {
        if self.url.is_some() {
            return None;
        }
        // Desktop IPC has no in-place reconnect; the host installs a new client.
        self.socket().requests.with_ready(action)
    }

    /// Close the captured socket, not any replacement installed while waiting
    /// for the writer. Fail its pending calls before sending a courtesy frame.
    pub async fn close(&self) -> CliResult<()> {
        self.socket().close().await
    }
}

impl Drop for AlephClient {
    fn drop(&mut self) {
        self.socket().stop();
    }
}

/// Build the `connect` params: the surface name, plus the credential fields
/// when one is presented.
fn build_connect_params(
    device_name: &str,
    credential: Option<&ConnectionCredential>,
) -> serde_json::Map<String, Value> {
    let mut params = serde_json::Map::new();
    params.insert(
        "device_name".to_string(),
        Value::String(device_name.to_string()),
    );
    match credential {
        Some(ConnectionCredential::Device(credential)) => {
            credential.write_connect_params(&mut params);
        }
        Some(ConnectionCredential::OriginalDeviceToken(token)) => {
            params.insert("device_token".into(), Value::String(token.clone()));
        }
        Some(ConnectionCredential::SharedToken(token)) => {
            params.insert("token".into(), Value::String(token.clone()));
        }
        None => {}
    }
    params
}

fn verify_original_device_token_response(
    authorized: Option<bool>,
    device_id: Option<String>,
    user_id: Option<String>,
) -> CliResult<VerifiedIdentity> {
    if authorized != Some(true) {
        return Err(CliError::Rpc {
            code: AUTH_REQUIRED,
            message: "gateway did not authorize the device token".into(),
            data: None,
        });
    }
    let device_id = device_id.filter(|id| !id.is_empty()).ok_or_else(|| {
        CliError::Connection("gateway did not confirm the device token's identity".into())
    })?;
    Ok(VerifiedIdentity { device_id, user_id })
}

fn verify_shared_token_response(authorized: Option<bool>) -> CliResult<()> {
    if authorized == Some(true) {
        Ok(())
    } else {
        Err(CliError::Rpc {
            code: AUTH_REQUIRED,
            message: "gateway did not authorize the shared token".into(),
            data: None,
        })
    }
}

/// Decide whether a connect response proves the presented `credential` was
/// validated by the Gateway. Pure so the fail-closed rules are unit-testable.
fn verify_credential_response(
    credential: &DeviceCredential,
    authorized: Option<bool>,
    device_id: Option<String>,
    user_id: Option<String>,
    issued_device_token: Option<&str>,
) -> CliResult<VerifiedIdentity> {
    if authorized != Some(true) {
        return Err(CliError::Rpc {
            code: AUTH_REQUIRED,
            message: "gateway did not authorize the device credential".into(),
            data: None,
        });
    }
    let Some(device_id) = device_id.filter(|d| !d.is_empty()) else {
        return Err(CliError::Connection(
            "gateway did not confirm a device identity for the credential".into(),
        ));
    };
    if device_id != credential.device_id() {
        return Err(CliError::Connection(
            "gateway resolved the credential to a different device than expected".into(),
        ));
    }
    if credential.is_bootstrap_ticket() && issued_device_token.is_none_or(str::is_empty) {
        return Err(CliError::Connection(
            "gateway accepted the bootstrap ticket but returned no device token".into(),
        ));
    }
    Ok(VerifiedIdentity { device_id, user_id })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{net::TcpListener, sync::oneshot};

    #[test]
    fn selection_v3_requires_explicit_request_and_at_least_one_complete_source() {
        use aleph_protocol::system_hello::Feature::*;
        let request = [
            LiveEvents,
            ChatTranscript,
            WorkspaceV1,
            WorkspaceCatalogV1,
            WorkspaceCatalogV2,
            WorkspaceSelectionV3,
            WorkspaceDocumentV1,
            WorkspaceTradeV1,
            WorkspaceTradeTimeV1,
        ];
        let mut admitted = 0;
        for mask in 0..1024 {
            let mut grant: Vec<_> = request
                .iter()
                .enumerate()
                .filter(|(index, _)| mask & (1 << index) != 0)
                .map(|(_, feature)| feature.clone())
                .collect();
            if mask >= 512 {
                grant.extend([WorkspaceSelectionV3, WorkspaceSelectionV3]);
            }
            if !grant.contains(&WorkspaceSelectionV3) {
                continue;
            }
            let expected = mask < 512 && mask & 63 == 63 && (mask & 64 != 0 || mask & 384 == 384);
            assert_eq!(valid_feature_grant(&request, &grant), expected, "{mask}");
            assert!(!valid_feature_grant(&request[..5], &grant));
            admitted += usize::from(expected);
        }
        assert_eq!(admitted, 5);
    }

    #[test]
    fn workspace_apps_grant_requires_explicit_request_and_catalogs() {
        use aleph_protocol::system_hello::Feature::*;
        let features = [
            WorkspaceV1,
            WorkspaceCatalogV1,
            WorkspaceCatalogV2,
            LiveEvents,
            WorkspaceAppsV1,
        ];
        assert!(valid_feature_grant(&features, &features));
        assert!(valid_feature_grant(&features, &features[..4]));
        assert!(!valid_feature_grant(&features[..4], &features));
        let duplicate = [features.as_slice(), &features[4..]].concat();
        assert!(!valid_feature_grant(&features, &duplicate));
        for i in 0..4 {
            let mut incomplete = features.to_vec();
            incomplete.remove(i);
            assert!(!valid_feature_grant(&features, &incomplete));
        }
    }

    #[test]
    fn selection_v4_grant_requires_explicit_request_and_history() {
        use aleph_protocol::system_hello::Feature::*;
        let features = [
            WorkspaceV1,
            WorkspaceCatalogV1,
            WorkspaceCatalogV2,
            LiveEvents,
            ChatTranscript,
            WorkspaceSelectionV4,
        ];
        assert!(valid_feature_grant(&features, &features));
        assert!(valid_feature_grant(&features, &features[..5]));
        assert!(!valid_feature_grant(&features[..5], &features));
        let duplicate = [features.as_slice(), &features[5..]].concat();
        assert!(!valid_feature_grant(&features, &duplicate));
        for i in 0..5 {
            let mut incomplete = features.to_vec();
            incomplete.remove(i);
            assert!(!valid_feature_grant(&features, &incomplete));
        }
    }

    #[test]
    fn selection_grant_requires_explicit_request_and_history() {
        use aleph_protocol::system_hello::Feature::*;
        let features = [
            WorkspaceV1,
            WorkspaceCatalogV1,
            WorkspaceCatalogV2,
            LiveEvents,
            ChatTranscript,
            WorkspaceSelectionV2,
        ];
        assert!(valid_feature_grant(&features, &features));
        assert!(valid_feature_grant(&features, &features[..5]));
        assert!(!valid_feature_grant(&features[..5], &features));
        for i in 0..5 {
            let mut incomplete = features.to_vec();
            incomplete.remove(i);
            assert!(!valid_feature_grant(&features, &incomplete));
        }
    }

    #[test]
    fn catalog_grant_requires_explicit_request_and_both_versions() {
        use aleph_protocol::system_hello::Feature::{
            WorkspaceCatalogV1 as V1, WorkspaceCatalogV2 as V2,
        };
        assert!(valid_feature_grant(&[V1, V2], &[V1, V2]));
        assert!(valid_feature_grant(&[V1, V2], &[V1]));
        assert!(!valid_feature_grant(&[V1], &[V1, V2]));
        assert!(!valid_feature_grant(&[V1, V2], &[V2]));
        assert!(!valid_feature_grant(&[V2], &[V2]));
    }

    #[tokio::test]
    async fn remote_workspace_grant_requires_verified_subject_and_current_socket_reply() {
        use serde_json::json;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        let hello = json!({
            "protocol": {"major": 1, "minor": 0},
            "client": {"name": "test", "version": "1", "platform": "test", "ui_runtime": "nsh"},
            "features": ["workspace_v1", "workspace_catalog_v1", "workspace_catalog_v2",
                         "live_events", "chat_transcript", "workspace_selection_v2",
                         "workspace_selection_v3", "workspace_document_v1", "workspace_trade_v1", "workspace_trade_time_v1", "workspace_selection_v4", "workspace_apps_v1"]
        });
        let mut desktop = hello.clone();
        desktop["features"]
            .as_array_mut()
            .unwrap()
            .push(json!("workspace_design_review_v1"));
        let request = serde_json::from_value(desktop).unwrap();
        let server = tokio::spawn(async move {
            for attempt in 0..14 {
                let (stream, _) = listener.accept().await.unwrap();
                let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
                let frame = ws.next().await.unwrap().unwrap();
                let req: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
                assert_eq!(req["params"]["workspace_hello"], hello);
                let mut result = json!({"role":"member", "authorized":true, "device_id":"device", "user_id":"alice"});
                if attempt != 3 {
                    result["workspace_hello"] = json!({
                        "protocol": hello["protocol"], "features": hello["features"], "connection_id":"conn",
                        "server":{"name":"test", "version":"1"},
                        "limits":{"max_message_bytes":1024, "max_inflight_requests":1}
                    });
                }
                match attempt {
                    1 | 2 => {
                        let duplicate = if attempt == 1 {
                            "workspace_selection_v2"
                        } else {
                            "live_events"
                        };
                        result["workspace_hello"]["features"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!(duplicate));
                    }
                    4 => result["user_id"] = Value::Null,
                    5 => {
                        result["workspace_hello"]["features"] =
                            json!(["workspace_v1", "workspace_sheet_v1"])
                    }
                    6 => result["workspace_hello"] = json!({}),
                    7 => result["workspace_hello"]["features"]
                        .as_array_mut()
                        .unwrap()
                        .truncate(8),
                    8 => {
                        result["workspace_hello"]["features"]
                            .as_array_mut()
                            .unwrap()
                            .remove(7);
                    }
                    9 => result["workspace_hello"]["features"]
                        .as_array_mut()
                        .unwrap()
                        .truncate(6),
                    10 => result["workspace_hello"]["features"]
                        .as_array_mut()
                        .unwrap()
                        .truncate(7),
                    11 => result["workspace_hello"]["server"]["name"] = json!(" "),
                    13 => {
                        result["workspace_hello"]["features"] = json!([
                            "workspace_v1",
                            "workspace_catalog_v1",
                            "workspace_catalog_v2",
                            "live_events",
                            "workspace_apps_v1"
                        ])
                    }
                    12 => result["workspace_hello"]["limits"]["max_inflight_requests"] = json!(0),
                    _ => {}
                }
                let reply = json!({"jsonrpc":"2.0", "id":req["id"], "result":result});
                ws.send(Message::Text(reply.to_string().into()))
                    .await
                    .unwrap();
                let _ = ws.next().await;
            }
        });
        let config = CliConfig::default();
        let (client, _) = AlephClient::connect_remote_panel(
            &url,
            &config,
            ConnectionCredential::OriginalDeviceToken("aleph-dt-direct".into()),
            request,
        )
        .await
        .unwrap();
        assert_eq!(client.hello_workspace_v1(), Some(true));
        assert!(client.hello_workspace_selection_v2());
        assert!(!client.hello_workspace_design_review_v1());
        let selection = client.hello_workspace_selection_v3();
        assert!(selection.paragraph && selection.time);
        assert!(client.hello_workspace_selection_v4());
        assert!(client.hello_workspace_apps_v1());
        for attempt in 1..14 {
            client.close().await.unwrap();
            assert_eq!(client.hello_workspace_selection_v3(), Default::default());
            assert!(!client.hello_workspace_selection_v4());
            assert!(!client.hello_workspace_apps_v1());
            client.reconnect(&config).await.unwrap();
            assert_eq!(client.hello_workspace_selection_v4(), attempt == 8);
            assert_eq!(client.hello_workspace_apps_v1(), matches!(attempt, 8 | 13));
            let legacy = matches!(attempt, 7..=9 | 11 | 12);
            assert_eq!(client.hello_workspace_v1(), Some(legacy || attempt == 13));
            assert_eq!(client.hello_workspace_selection_v2(), legacy);
            let selection = client.hello_workspace_selection_v3();
            assert_eq!(selection.paragraph, attempt == 7);
            assert_eq!(selection.time, attempt == 8);
        }
        client.close().await.unwrap();
        server.await.unwrap();
    }

    #[test]
    fn original_tauri_shared_token_uses_the_legacy_handshake_field() {
        let credential = ConnectionCredential::SharedToken("aleph-shared-secret".into());
        let params = build_connect_params("Aleph Desktop", Some(&credential));
        assert_eq!(params["token"], "aleph-shared-secret");
        assert!(!params.contains_key("device_token"));
        assert!(!params.contains_key("bootstrap_ticket"));
        assert!(!params.contains_key("device_id"));
        verify_shared_token_response(Some(true)).unwrap();
        assert!(verify_shared_token_response(Some(false)).is_err());
        assert!(verify_shared_token_response(None).is_err());

        let device = ConnectionCredential::OriginalDeviceToken("aleph-dt-token".into());
        let params = build_connect_params("Aleph Desktop", Some(&device));
        assert_eq!(params["device_token"], "aleph-dt-token");
        assert!(!params.contains_key("device_id"));
        assert!(!params.contains_key("bootstrap_ticket"));
        assert!(!params.contains_key("token"));
        let identity = verify_original_device_token_response(
            Some(true),
            Some("server-device".into()),
            Some("owner".into()),
        )
        .unwrap();
        assert_eq!(identity.device_id, "server-device");
        assert!(verify_original_device_token_response(Some(true), None, None).is_err());
    }

    #[tokio::test]
    async fn original_tauri_credentials_complete_websocket_handshakes() {
        async fn reply_server(device: bool) -> (String, tokio::task::JoinHandle<Value>) {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let server = tokio::spawn(async move {
                let (stream, _) = listener.accept().await.unwrap();
                let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
                let first = ws.next().await.unwrap().unwrap();
                let request: Value = serde_json::from_str(first.to_text().unwrap()).unwrap();
                let mut result = serde_json::json!({ "role": "operator", "authorized": true });
                if device {
                    result["device_id"] = Value::String("server-device".into());
                    result["user_id"] = Value::String("owner".into());
                }
                let reply = serde_json::json!({
                    "jsonrpc": "2.0", "id": request["id"], "result": result,
                });
                ws.send(Message::Text(reply.to_string().into()))
                    .await
                    .unwrap();
                assert!(matches!(ws.next().await, Some(Ok(Message::Close(_)))));
                request
            });
            (format!("ws://{addr}"), server)
        }

        let config = CliConfig::default();
        let (url, server) = reply_server(false).await;
        let (shared, _events) =
            AlephClient::connect_with_shared_token(&url, &config, "shared-gateway-token".into())
                .await
                .unwrap();
        assert!(shared.verified_identity().is_none());
        assert!(shared.credential_for_persistence().is_none());
        shared.close().await.unwrap();
        let shared_request = server.await.unwrap();
        assert_eq!(shared_request["params"]["token"], "shared-gateway-token");
        assert!(!shared_request["params"]
            .as_object()
            .unwrap()
            .contains_key("device_id"));

        let (url, server) = reply_server(true).await;
        let (device, _events) =
            AlephClient::connect_with_device_token(&url, &config, "aleph-dt-direct".into())
                .await
                .unwrap();
        let identity = device.verified_identity().unwrap();
        assert_eq!(identity.device_id, "server-device");
        assert_eq!(identity.user_id.as_deref(), Some("owner"));
        let persisted = device.credential_for_persistence().unwrap();
        assert_eq!(persisted.device_id(), "server-device");
        assert_eq!(persisted.persistable_parts().unwrap().1, "aleph-dt-direct");
        device.close().await.unwrap();
        let device_request = server.await.unwrap();
        assert_eq!(device_request["params"]["device_token"], "aleph-dt-direct");
        assert!(!device_request["params"]
            .as_object()
            .unwrap()
            .contains_key("device_id"));
    }

    /// The gateway rejects and *closes* any connection whose first frame is
    /// not `connect`, so a client that hands back a live handle before
    /// handshaking is useless — every later call dies on a dead socket. This
    /// pins the wire-level invariant that made twenty CLI command modules
    /// silently non-functional when the handshake was a separate opt-in step.
    #[tokio::test]
    async fn connect_handshakes_before_handing_back_the_client() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            // Bounded so a regression that drops the handshake fails the test
            // instead of hanging it: with nothing sent, `next()` never returns.
            let first = tokio::time::timeout(Duration::from_secs(5), ws.next())
                .await
                .expect("client sent no frame — the handshake was skipped")
                .unwrap()
                .unwrap();
            let req: Value = serde_json::from_str(first.to_text().unwrap()).unwrap();
            let reply = serde_json::json!({
                "jsonrpc": "2.0",
                "id": req["id"],
                "result": { "role": "operator" },
            });
            ws.send(Message::Text(reply.to_string().into()))
                .await
                .unwrap();
            assert!(matches!(
                tokio::time::timeout(Duration::from_secs(5), ws.next())
                    .await
                    .unwrap(),
                Some(Ok(Message::Close(_)))
            ));
            req
        });

        let config = CliConfig {
            device_name: "test-device".to_string(),
            ..CliConfig::default()
        };
        let (client, _events) = AlephClient::connect(&format!("ws://{addr}"), &config)
            .await
            .unwrap();

        assert!(client.is_connected());
        client.close().await.unwrap();
        let first = server.await.unwrap();
        assert_eq!(
            first["method"], "connect",
            "the first frame on the wire must be the handshake"
        );
        assert_eq!(
            first["params"]["device_name"], "test-device",
            "the handshake must carry the configured device name"
        );
        assert_eq!(
            client.role(),
            "operator",
            "the server-assigned role must be latched for callers to read"
        );
    }

    #[tokio::test]
    async fn request_value_roundtrip() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            assert_eq!(
                serve_handshake(&mut ws, "operator").await["method"],
                "connect"
            );
            for (method, mut reply) in [
                ("probe", serde_json::json!({"result": {"ok": true}})),
                ("number", serde_json::json!({"result": "wrong type"})),
                (
                    "refused",
                    serde_json::json!({"error": {
                        "code": -32001, "message": "denied", "data": {"reason": "role"}
                    }}),
                ),
            ] {
                let frame = ws.next().await.unwrap().unwrap();
                let req: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
                assert_eq!(req["method"], method);
                reply["jsonrpc"] = Value::from("2.0");
                reply["id"] = req["id"].clone();
                ws.send(Message::Text(reply.to_string().into()))
                    .await
                    .unwrap();
            }
        });

        let (client, _events) =
            AlephClient::connect(&format!("ws://{addr}"), &CliConfig::default())
                .await
                .unwrap();
        let socket = client.socket();
        let timeout = Duration::from_secs(2);
        let reply = client
            .request_value(&socket, client.next_id(), "probe", None, timeout, false)
            .await
            .unwrap();
        assert_eq!(reply, serde_json::json!({"ok": true}));

        let bad_id = client
            .id_counter
            .load(std::sync::atomic::Ordering::Relaxed)
            .to_string();
        let invalid = std::collections::BTreeMap::from([((1, 2), 3)]);
        assert!(matches!(
            client.call::<_, Value>("invalid", Some(invalid)).await,
            Err(CliError::Json(_))
        ));
        // The failed call must leave its ID available and send no frame.
        drop(socket.requests.reserve(bad_id, "invalid", false).unwrap());
        assert!(matches!(
            client.call_with_timeout::<(), u32>("number", None, timeout).await,
            Err(CliError::Json(error)) if error.is_data()
        ));
        let err = client.call::<(), Value>("refused", None).await.unwrap_err();
        let CliError::Rpc {
            code,
            message,
            data,
        } = err
        else {
            panic!("expected an RPC error, got {err:?}");
        };
        assert_eq!(code, -32001);
        assert_eq!(message, "denied");
        assert_eq!(data, Some(serde_json::json!({"reason": "role"})));
        server.await.unwrap();
    }

    #[tokio::test]
    async fn a_handshake_reply_does_not_reopen_a_socket_already_closed() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            assert_eq!(
                serve_handshake(&mut ws, "operator").await["method"],
                "connect"
            );
            ws.send(Message::Close(None)).await.unwrap();
        });
        tokio::time::timeout(Duration::from_secs(5), async {
            let config = CliConfig::default();
            let (client, _) = AlephClient::open(&format!("ws://{addr}"), &config)
                .await
                .unwrap();
            let socket = client.socket();
            let handshake = client.finish_handshake(&socket, &config);
            tokio::pin!(handshake);
            // Put the request on the wire, then let the reader consume both
            // the reply and Close before polling the handshake continuation.
            assert!(futures_util::poll!(&mut handshake).is_pending());
            server.await.unwrap();
            while !socket.requests.is_closed() {
                tokio::task::yield_now().await;
            }
            assert!(matches!(handshake.await, Err(CliError::Disconnected(_))));
            assert!(!client.is_connected());
        })
        .await
        .unwrap();
    }

    /// Full queues report loss of transcript and running snapshots without
    /// parking the reader that delivers RPC responses.
    #[tokio::test]
    async fn full_event_queues_report_loss_and_still_deliver_rpc_reply() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            serve_handshake(&mut ws, "operator").await;
            let request = ws.next().await.unwrap().unwrap();
            let request: Value = serde_json::from_str(request.to_text().unwrap()).unwrap();
            for _ in 0..101 {
                let event = serde_json::json!({
                    "method": "stream.response_chunk",
                    "params": { "type": "response_chunk", "run_id": "busy", "seq": 1,
                        "content": "x", "chunk_index": 0, "is_final": false }
                });
                ws.send(Message::Text(event.to_string().into()))
                    .await
                    .unwrap();
            }
            let topic = serde_json::json!({"method": "event", "params": {"topic": "team.changed", "data": null}});
            for _ in 0..TOPIC_EVENT_BUFFER {
                ws.send(Message::Text(topic.to_string().into()))
                    .await
                    .unwrap();
            }
            let plan = serde_json::json!({"method": "event", "params": {
                "topic": aleph_protocol::plan::PLAN_CHANGED_TOPIC, "data": {}
            }});
            ws.send(Message::Text(plan.to_string().into()))
                .await
                .unwrap();
            let snapshot = serde_json::json!({
                "method": RUNNING_SET_TOPIC,
                "params": { "type": "running_set_changed", "seq": 2, "running": [] }
            });
            ws.send(Message::Text(snapshot.to_string().into()))
                .await
                .unwrap();
            ws.send(Message::Text(
                serde_json::json!({
                    "jsonrpc": "2.0", "id": request["id"], "result": { "alive": true }
                })
                .to_string()
                .into(),
            ))
            .await
            .unwrap();
            // Wait for the client's explicit close; do not make the result
            // depend on the reader winning a race with socket teardown.
            while let Some(Ok(message)) = ws.next().await {
                if message.is_close() {
                    break;
                }
            }
        });
        let (client, mut events) =
            AlephClient::connect(&format!("ws://{addr}"), &CliConfig::default())
                .await
                .unwrap();
        let before = client.stream_continuity();
        let response: Value = client
            .call_with_timeout("probe", None::<()>, Duration::from_secs(5))
            .await
            .expect("a full event queue must not block an RPC response");
        assert_eq!(response["alive"], true);
        let after = client.stream_continuity();
        assert_eq!(after.generation, before.generation);
        assert_eq!(after.dropped_events, before.dropped_events + 3);
        assert_eq!(
            client.take_topic_events().unwrap().len(),
            TOPIC_EVENT_BUFFER
        );
        assert_eq!(events.len(), 100);
        assert_eq!(events.recv().await.unwrap().run_id(), "busy");
        client.close().await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), server)
            .await
            .unwrap()
            .unwrap();
    }

    /// Handshake one connection, answering with `role`.
    async fn serve_handshake(
        ws: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
        role: &str,
    ) -> Value {
        let first = tokio::time::timeout(Duration::from_secs(5), ws.next())
            .await
            .expect("client sent no frame — the handshake was skipped")
            .unwrap()
            .unwrap();
        let req: Value = serde_json::from_str(first.to_text().unwrap()).unwrap();
        let reply = serde_json::json!({
            "jsonrpc": "2.0",
            "id": req["id"],
            "result": { "role": role },
        });
        ws.send(Message::Text(reply.to_string().into()))
            .await
            .unwrap();
        req
    }

    /// A reconnect rebuilds the socket UNDER the caller, not beside it.
    ///
    /// The receiver handed out at `connect` is the one a long-lived client has
    /// been selecting on since launch; if a reconnect produced a new one, every
    /// frame after the first drop would land somewhere nobody is reading and
    /// the client would look connected and deaf. The replacement read loop is
    /// therefore spawned onto the SAME sender.
    ///
    /// Also pins that the replacement connection handshakes: the gateway closes
    /// any socket whose first frame is not `connect`, so skipping it would
    /// produce a "reconnect" that dies immediately and silently.
    #[tokio::test]
    async fn a_reconnect_feeds_the_receiver_the_caller_already_holds() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let (drop_first, first_ready) = oneshot::channel();
        let server = tokio::spawn(async move {
            // Vanish after the handshake actually made the client ready.
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            serve_handshake(&mut ws, "operator").await;
            first_ready.await.unwrap();
            drop(ws);

            // Second socket: handshake again, then push a frame.
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            let req = serve_handshake(&mut ws, "operator").await;
            assert_eq!(
                req["method"], "connect",
                "the replacement socket must handshake too, or the gateway closes it"
            );
            let frame = serde_json::json!({
                "jsonrpc": "2.0",
                "method": "stream.run_accepted",
                "params": {
                    "type": "run_accepted",
                    "run_id": "run-after-reconnect",
                    "session_key": "agent:main:main:s1",
                    "accepted_at": "2026-08-23T10:00:00Z",
                },
            });
            ws.send(Message::Text(frame.to_string().into()))
                .await
                .unwrap();
            assert!(matches!(
                tokio::time::timeout(Duration::from_secs(5), ws.next())
                    .await
                    .unwrap(),
                Some(Ok(Message::Close(_)))
            ));
        });

        let config = CliConfig {
            device_name: "test-device".to_string(),
            ..CliConfig::default()
        };
        let (client, mut events) = AlephClient::connect(&format!("ws://{addr}"), &config)
            .await
            .unwrap();

        assert!(client.is_connected());
        drop_first.send(()).unwrap();
        // The drop is observed by the read loop, not by the caller, so wait for
        // it rather than assuming a scheduling order.
        for _ in 0..200 {
            if !client.is_connected() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(
            !client.is_connected(),
            "a socket the server closed must be reported dead"
        );

        client.reconnect(&config).await.expect("reconnect failed");
        assert!(client.is_connected());
        assert_eq!(
            client.role(),
            "operator",
            "the role is re-latched from the new handshake, not carried over"
        );

        let event = tokio::time::timeout(Duration::from_secs(5), events.recv())
            .await
            .expect("the receiver held since launch must still deliver")
            .expect("the event channel must not close across a reconnect");
        assert_eq!(event.run_id(), "run-after-reconnect");
        client.close().await.unwrap();
        server.await.unwrap();
    }

    /// A request in flight when the socket dies fails NOW, not at its timeout.
    ///
    /// Nothing can answer it — the task that would route the response is the
    /// one noticing the socket is gone — so leaving the caller parked for the
    /// full timeout is thirty seconds of a UI insisting it is still working.
    /// It also strands a reconnect whose handshake was the request in flight.
    #[tokio::test]
    async fn a_dying_socket_fails_the_request_waiting_on_it() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let (done, mut finished) = oneshot::channel();
        let server = tokio::spawn(async move {
            let mut requests = 0;
            loop {
                let (stream, _) = tokio::select! {
                    result = listener.accept() => result.unwrap(),
                    _ = &mut finished => return requests,
                };
                let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
                serve_handshake(&mut ws, "operator").await;
                let frame = ws.next().await.unwrap().unwrap();
                let req: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
                assert_eq!(req["method"], "noop");
                requests += 1;
                // Drop without answering, but keep accepting any retries.
            }
        });

        let config = CliConfig::default();
        let (client, _events) = AlephClient::connect(&format!("ws://{addr}"), &config)
            .await
            .unwrap();

        let started = std::time::Instant::now();
        let err = client
            .call_with_timeout::<_, Value>("noop", None::<()>, Duration::from_secs(20))
            .await
            .expect_err("a request nobody can answer must not succeed");
        done.send(()).unwrap();
        assert_eq!(
            server.await.unwrap(),
            1,
            "a sent request must not be retried"
        );

        assert!(
            matches!(err, CliError::Disconnected(_)),
            "the caller must be told the connection died, not that it timed out: {err:?}"
        );
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the caller waited {:?} — the pending map was not cleared when the \
             read loop ended",
            started.elapsed()
        );
    }

    #[tokio::test]
    async fn cancellation_releases_the_current_socket_during_reconnect() {
        assert_cancelled_socket_is_released(true).await;
    }

    #[tokio::test]
    async fn cancellation_releases_the_current_socket_during_close() {
        assert_cancelled_socket_is_released(false).await;
    }

    async fn assert_cancelled_socket_is_released(cancel_reconnect: bool) {
        use tokio_tungstenite::tungstenite::error::ProtocolError;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (seen_connect, waiting_for_reply) = oneshot::channel();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            serve_handshake(&mut ws, "operator").await;
            if cancel_reconnect {
                let (stream, _) = listener.accept().await.unwrap();
                ws = tokio_tungstenite::accept_async(stream).await.unwrap();
                let frame = ws.next().await.unwrap().unwrap();
                let request: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
                assert_eq!(request["method"], "connect");
                seen_connect.send(()).unwrap();
            }
            let termination = ws.next().await;
            assert!(
                matches!(
                    termination,
                    None | Some(Ok(Message::Close(_)))
                        | Some(Err(tokio_tungstenite::tungstenite::Error::Protocol(
                            ProtocolError::ResetWithoutClosingHandshake
                        )))
                ),
                "expected close or EOF, got {termination:?}"
            );
        });
        tokio::time::timeout(Duration::from_secs(3), async {
            let config = CliConfig::default();
            let (client, _events) = AlephClient::connect(&format!("ws://{addr}"), &config)
                .await
                .unwrap();
            if cancel_reconnect {
                // Reconnect requires a disconnected current socket. Leave the
                // client alive while the candidate's peer sees termination.
                client.close().await.unwrap();
                let mut reconnect = Box::pin(client.reconnect(&config));
                tokio::select! {
                    result = &mut reconnect => panic!("unanswered handshake returned: {result:?}"),
                    seen = waiting_for_reply => seen.unwrap(),
                }
                drop(reconnect);
            } else {
                let socket = client.socket();
                let writer = socket.write.lock().await;
                let mut close = Box::pin(client.close());
                assert!(futures_util::poll!(&mut close).is_pending());
                drop(close);
                drop(writer);
            }
            server.await.unwrap();
            assert!(!client.is_connected());
        })
        .await
        .unwrap_or_else(|_| panic!("live client kept socket open (reconnect: {cancel_reconnect})"));
    }

    #[tokio::test]
    async fn reconnect_does_not_resend_or_route_old_writes_to_new_socket() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (old_seen_tx, old_seen_rx) = oneshot::channel();
        let stream_frame = |run_id: &str| {
            serde_json::json!({"jsonrpc":"2.0", "method":"stream.run_accepted", "params": {
            "type":"run_accepted", "run_id": run_id, "session_key":"agent:main:main:s1", "accepted_at":"2026-08-23T10:00:00Z"
        }}).to_string()
        };
        let topic_frame = |topic: &str| {
            serde_json::json!({"jsonrpc":"2.0", "method":"event", "params": {"topic":topic, "data":{}}}).to_string()
        };
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut old = tokio_tungstenite::accept_async(stream).await.unwrap();
            serve_handshake(&mut old, "operator").await;
            let msg = old.next().await.unwrap().unwrap();
            let request: Value = serde_json::from_str(msg.to_text().unwrap()).unwrap();
            assert_eq!(request["method"], "old-request");
            old_seen_tx.send(()).unwrap();

            // The old request may have taken effect. Do not answer it or the
            // close frame, even after a replacement has been installed.
            let (stream, _) = listener.accept().await.unwrap();
            let mut replacement = tokio_tungstenite::accept_async(stream).await.unwrap();
            assert_eq!(
                serve_handshake(&mut replacement, "operator").await["method"],
                "connect"
            );
            let msg = replacement.next().await.unwrap().unwrap();
            let request: Value = serde_json::from_str(msg.to_text().unwrap()).unwrap();
            assert_eq!(request["method"], "new-request");
            let result = serde_json::json!({"jsonrpc":"2.0", "id":request["id"], "result":"new"});
            replacement
                .send(Message::Text(stream_frame("new").into()))
                .await
                .unwrap();
            replacement
                .send(Message::Text(topic_frame("new").into()))
                .await
                .unwrap();
            replacement
                .send(Message::Text(result.to_string().into()))
                .await
                .unwrap();
            assert!(matches!(
                replacement.next().await,
                Some(Ok(Message::Close(_)))
            ));
        });

        tokio::time::timeout(Duration::from_secs(5), async {
            let config = CliConfig::default();
            let (client, mut events) = AlephClient::connect(&format!("ws://{addr}"), &config)
                .await
                .unwrap();
            let mut topics = client.take_topic_events().unwrap();
            let retired = client.socket();
            let before = client.stream_continuity();
            let old = client.call::<_, Value>("old-request", None::<()>);
            tokio::pin!(old);
            tokio::select! {
                result = &mut old => panic!("unanswered call finished before close: {result:?}"),
                seen = old_seen_rx => seen.unwrap(),
            }
            let writer = retired.write.lock().await;
            let queued = client.call::<_, Value>("queued-old-write", None::<()>);
            tokio::pin!(queued);
            assert!(futures_util::poll!(&mut queued).is_pending());
            let closing = client.close();
            tokio::pin!(closing);
            assert!(futures_util::poll!(&mut closing).is_pending());
            assert!(matches!(
                futures_util::poll!(&mut old),
                std::task::Poll::Ready(Err(CliError::Disconnected(_)))
            ));
            // Installing and handshaking a second writer cannot wait on the first.
            client.reconnect(&config).await.unwrap();
            drop(writer);
            assert!(matches!(queued.await, Err(CliError::Disconnected(_))));
            closing.await.unwrap();
            assert!(retired.write.lock().await.is_none());
            // Model a retired reader already holding a frame as the install won.
            AlephClient::handle_message(&stream_frame("old"), &retired, &client.delivery).await;
            AlephClient::handle_message(&topic_frame("old"), &retired, &client.delivery).await;
            AlephClient::handle_message(
                r#"{"method":"stream.bad","params":{}}"#,
                &retired,
                &client.delivery,
            )
            .await;
            assert_eq!(
                client
                    .call::<_, Value>("new-request", None::<()>)
                    .await
                    .unwrap(),
                "new"
            );
            assert_eq!(events.recv().await.unwrap().run_id(), "new");
            assert_eq!(topics.recv().await.unwrap().topic, "new");
            assert!(events.try_recv().is_err());
            assert!(topics.try_recv().is_err());
            assert_eq!(
                client.stream_continuity(),
                StreamContinuity {
                    generation: before.generation + 1,
                    dropped_events: before.dropped_events
                }
            );
            client.close().await.unwrap();
            server.await.unwrap();
        })
        .await
        .unwrap();
    }

    /// A superseded read loop must not report the LIVE connection as dead.
    ///
    /// The old server leaves the first connection unanswered until after
    /// reconnect. The replacement must deliver events and still serve RPCs.
    #[tokio::test]
    async fn a_superseded_read_loop_does_not_kill_the_live_connection() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        tokio::spawn(async move {
            let (s1, _) = listener.accept().await.unwrap();
            let mut ws1 = tokio_tungstenite::accept_async(s1).await.unwrap();
            serve_handshake(&mut ws1, "operator").await;

            // Deliberately do not read or answer the client's `close()` frame.
            let (s2, _) = listener.accept().await.unwrap();
            let mut ws2 = tokio_tungstenite::accept_async(s2).await.unwrap();
            serve_handshake(&mut ws2, "operator").await;

            // Tear down the first server peer only after the replacement handshake.
            drop(ws1);

            let frame = serde_json::json!({
                "jsonrpc": "2.0",
                "method": "stream.run_accepted",
                "params": {
                    "type": "run_accepted",
                    "run_id": "run-on-the-live-socket",
                    "session_key": "agent:main:main:s1",
                    "accepted_at": "2026-08-23T10:00:00Z",
                },
            });
            ws2.send(Message::Text(frame.to_string().into()))
                .await
                .unwrap();

            // Answer whatever the client asks next, so the test can prove the
            // connection is still usable and not merely still flagged.
            while let Some(Ok(msg)) = ws2.next().await {
                let Ok(text) = msg.to_text() else { continue };
                let Ok(req) = serde_json::from_str::<Value>(text) else {
                    continue;
                };
                let reply = serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": req["id"],
                    "result": { "ok": true },
                });
                if ws2
                    .send(Message::Text(reply.to_string().into()))
                    .await
                    .is_err()
                {
                    break;
                }
            }
        });

        let config = CliConfig::default();
        let (client, mut events) = AlephClient::connect(&format!("ws://{addr}"), &config)
            .await
            .unwrap();

        client.close().await.unwrap();
        assert!(!client.is_connected());

        client.reconnect(&config).await.expect("reconnect failed");
        assert!(client.is_connected());

        // Arrives on the live socket, and its arrival means the server has
        // already dropped the first one.
        let event = tokio::time::timeout(Duration::from_secs(5), events.recv())
            .await
            .expect("the live socket must deliver")
            .expect("channel closed");
        assert_eq!(event.run_id(), "run-on-the-live-socket");

        let answered: Value = client
            .call_with_timeout("noop", None::<()>, Duration::from_secs(5))
            .await
            .expect("the live connection must still serve calls");
        assert_eq!(answered["ok"], true);
        assert!(client.is_connected());
    }
}

/// The wire contract this client is the consuming half of.
///
/// These are the tests that did not exist while `aleph ask` and the TUI were
/// blind to every event a real gateway sent: the parse lived inside
/// `handle_message`, whose `write` argument cannot be built without a socket,
/// so the only coverage of the event path went through a fake server in the
/// module above — and a fake server sends what the code expects, which is
/// precisely the shape the real one did not.
#[cfg(test)]
mod wire_contract {
    use super::{classify_frame, Inbound};

    #[cfg(any(unix, windows))]
    #[test]
    fn desktop_long_history_is_scoped_to_content_and_pending_request() {
        use super::{local_ipc, parse_desktop_reply, RequestState};
        let requests = std::sync::Arc::new(RequestState::new());
        assert!(requests.mark_ready());
        let _history = requests.reserve("1".into(), "chat.history", false).unwrap();
        let _other = requests
            .reserve("2".into(), "sessions.list", false)
            .unwrap();
        let content = "汉字".repeat(50_000);
        let reply = json!({"jsonrpc":"2.0", "id":"1", "result":{"messages":[{"content":content}]}});
        let text = reply.to_string();
        assert!(local_ipc::parse_payload(&text).is_err());
        assert_eq!(parse_desktop_reply(&text, &requests).unwrap(), reply);
        for bad in [
            text.replace("\"1\"", "\"2\""),
            text.replace("\"1\"", "1"),
            text.replace("\"content\"", "\"role\""),
            text.replace("\"messages\"", "\"other\""),
            text.replace("\"result\"", "\"error\""),
            text.replace("\"result\"", "\"method\":\"chat.history\",\"result\""),
        ] {
            assert!(parse_desktop_reply(&bad, &requests).is_err());
        }
        requests.resolve("1", Ok(json!({})));
        assert!(parse_desktop_reply(&text, &requests).is_err());
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn voice_turn_desktop_large_reply_requires_exact_wire_id() {
        use super::{classify_value, local_ipc, parse_desktop_reply, RequestState};
        use aleph_protocol::panel_voice::VOICE_TURN_SYNTHESIZE_METHOD;
        use std::sync::Arc;

        let requests = Arc::new(RequestState::new());
        assert!(requests.mark_ready());
        let _pending = requests
            .reserve("1".into(), VOICE_TURN_SYNTHESIZE_METHOD, false)
            .unwrap();
        let mut reply = json!({"jsonrpc":"2.0", "id":1, "result":{"audio_base64":"AA=="}});
        let ordinary_reply = parse_desktop_reply(&reply.to_string(), &requests).unwrap();
        assert!(
            matches!(classify_value(ordinary_reply), Inbound::Response { id, .. } if id == "1")
        );

        reply["result"]["audio_base64"] = json!("A".repeat(local_ipc::MAX_STRING_BYTES + 4));
        assert!(parse_desktop_reply(&reply.to_string(), &requests).is_err());
        reply["id"] = json!("1");
        assert!(parse_desktop_reply(&reply.to_string(), &requests).is_ok());
    }
    use aleph_protocol::{JsonRpcRequest, StreamEvent};
    use serde_json::json;

    fn run_accepted_params() -> serde_json::Value {
        json!({
            "type": "run_accepted",
            "run_id": "run-1",
            "session_key": "default",
            "accepted_at": "2026-08-29T00:00:00Z",
        })
    }

    /// Reconciliation: the bytes the gateway emits are built by
    /// `JsonRpcRequest::notification` (`event_bus.rs::publish_frame`), and this
    /// feeds *that constructor's* output to the classifier rather than a
    /// hand-written string. The two halves of the envelope contract live in one
    /// type; a change to it moves both sides at once instead of stranding one.
    #[test]
    fn the_shared_notification_constructor_yields_an_event() {
        let text = serde_json::to_string(&JsonRpcRequest::notification(
            "stream.run_accepted",
            Some(run_accepted_params()),
        ))
        .unwrap();

        match classify_frame(&text) {
            Inbound::Event(event) => match *event {
                StreamEvent::RunAccepted { run_id, .. } => assert_eq!(run_id, "run-1"),
                other => panic!("wrong variant: {other:?}"),
            },
            other => panic!("the gateway's own envelope must classify as an event: {other:?}"),
        }
    }

    /// The regression itself, kept as its own claim.
    ///
    /// `serde_json::from_str::<JsonRpcRequest>` on this exact string fails with
    /// `missing field 'jsonrpc'`, and that failure used to discard the frame
    /// behind one `debug!` line — for `stream.*`, which is to say for the whole
    /// event plane of every client built on this crate. Server conformance is
    /// fixed too, but a client that needs the version tag to route a frame is a
    /// client one careless producer away from going deaf again.
    #[test]
    fn envelope_without_the_version_tag_still_yields_the_event() {
        let text = json!({
            "method": "stream.run_accepted",
            "params": run_accepted_params(),
        })
        .to_string();

        assert!(
            serde_json::from_str::<JsonRpcRequest>(&text).is_err(),
            "this test is only meaningful while the strict parse still rejects \
             these bytes — if it stops, this is asserting nothing"
        );
        assert!(
            matches!(classify_frame(&text), Inbound::Event(_)),
            "a notification missing only the version tag must still route"
        );
    }

    /// A server-initiated request carries BOTH `method` and `id`. Reading `id`
    /// first would file it as a response to a request this client never sent,
    /// which misses the pending map in silence and leaves the server waiting
    /// for a reply that never comes.
    #[test]
    fn a_server_request_is_not_read_as_a_response() {
        let text = json!({
            "jsonrpc": "2.0",
            "method": "sampling/createMessage",
            "id": "srv-1",
            "params": {},
        })
        .to_string();

        match classify_frame(&text) {
            Inbound::ServerRequest { method, id } => {
                assert_eq!(method, "sampling/createMessage");
                assert_eq!(id, json!("srv-1"));
            }
            other => panic!("expected a server request: {other:?}"),
        }
    }

    #[test]
    fn a_result_response_routes_by_id() {
        let text = json!({"jsonrpc": "2.0", "id": "7", "result": {"ok": true}}).to_string();
        match classify_frame(&text) {
            Inbound::Response { id, result } => {
                assert_eq!(id, "7");
                assert_eq!(result.unwrap()["ok"], true);
            }
            other => panic!("expected a response: {other:?}"),
        }
    }

    /// Numeric ids are stringified the same way [`super::AlephClient::next_id`]
    /// mints them, or the reply lands on nothing.
    #[test]
    fn a_numeric_id_matches_the_string_key_the_client_registered() {
        let text = json!({"jsonrpc": "2.0", "id": 7, "error": {"code": -32601, "message": "nope"}})
            .to_string();
        match classify_frame(&text) {
            Inbound::Response { id, result } => {
                assert_eq!(id, "7");
                assert_eq!(result.unwrap_err().code, -32601);
            }
            other => panic!("expected a response: {other:?}"),
        }
    }

    /// A response carrying neither half still has to resolve its caller —
    /// dropping it parks that call until the 30s timeout.
    #[test]
    fn a_response_with_neither_result_nor_error_still_resolves_its_caller() {
        let text = json!({"jsonrpc": "2.0", "id": "9"}).to_string();
        match classify_frame(&text) {
            Inbound::Response { result, .. } => {
                assert!(result.is_err(), "the caller must be told, not left waiting");
            }
            other => panic!("expected a response: {other:?}"),
        }
    }

    /// Session edits are live Panel events, not transcript frames or noise.
    #[test]
    fn panel_session_updates_decode_without_requesting_stream_recovery() {
        let text = json!({
            "method": "stream.session_updated",
            "params": {"type": "session_updated", "session_key": "s"},
        })
        .to_string();
        match classify_frame(&text) {
            Inbound::Event(event) => assert!(matches!(
                *event,
                StreamEvent::SessionUpdated { ref session_key, .. } if session_key == "s"
            )),
            other => panic!("expected a live session update: {other:?}"),
        }
        let receipt = json!({"method":"stream.session_receipt_changed","params":{"type":"session_receipt_changed","session_key":"s"}});
        assert!(
            matches!(classify_frame(&receipt.to_string()), Inbound::Event(event) if matches!(&*event, StreamEvent::SessionReceiptChanged { session_key } if session_key == "s"))
        );
        let running = json!({
            "method": "stream.running_set_changed",
            "params": {"type": "running_set_changed", "seq": 21, "running": ["s"]},
        })
        .to_string();
        match classify_frame(&running) {
            Inbound::Topic(event) => {
                assert_eq!(event.topic, "stream.running_set_changed");
                assert_eq!(event.data["seq"], 21);
                assert_eq!(event.data["running"], json!(["s"]));
            }
            other => panic!("expected a Panel running-set snapshot: {other:?}"),
        }
        let malformed = json!({"method": "stream.run_complete", "params": {}}).to_string();
        assert!(matches!(
            classify_frame(&malformed),
            Inbound::UnhandledNotification { loud: true, .. }
        ));
    }

    /// `stream.*` promises a `StreamEvent` — the server-side census
    /// (`gateway::events::frame_census`) exists to keep that promise — so one
    /// that fails to decode is a broken contract and must be audible. The
    /// `debug!` this replaced is why `stream.clarification_ended` reached the
    /// Panel for months while the TUI rendered a card for a question that had
    /// already ended.
    #[test]
    fn an_undecodable_stream_frame_is_loud() {
        let text = json!({
            "jsonrpc": "2.0",
            "method": "stream.something_new",
            "params": {"type": "something_new"},
        })
        .to_string();

        match classify_frame(&text) {
            Inbound::UnhandledNotification { loud, method, .. } => {
                assert!(loud, "a stream frame this client cannot decode is a defect");
                assert_eq!(method, "stream.something_new");
            }
            other => panic!("expected an unhandled notification: {other:?}"),
        }
    }

    /// …and the topic-event family decodes into [`Inbound::Topic`] — the
    /// plane the TUI's agents/tasks views consume (`run.subagent_tree`, …).
    /// Before this arm existed, every one of these frames died here as a
    /// quiet `UnhandledNotification` while the server pushed them faithfully.
    #[test]
    fn a_topic_event_notification_decodes_into_topic() {
        let text = json!({
            "method": "event",
            "params": {"topic": "run.subagent_tree", "data": {"kind": "spawned"}, "timestamp": 1},
        })
        .to_string();

        match classify_frame(&text) {
            Inbound::Topic(ev) => {
                assert_eq!(ev.topic, "run.subagent_tree");
                assert_eq!(ev.data["kind"], "spawned");
            }
            other => panic!("expected a topic event: {other:?}"),
        }
    }

    /// A topic frame missing its `topic`/`data` pair stays a QUIET unhandled
    /// notification (it is not a `stream.*` contract break; warning on each
    /// would bury the loud arm above in noise).
    #[test]
    fn a_malformed_topic_event_notification_is_quiet() {
        let text = json!({
            "method": "event",
            "params": {"topic": "connection.warning"},
        })
        .to_string();

        match classify_frame(&text) {
            Inbound::UnhandledNotification { loud, .. } => {
                assert!(
                    !loud,
                    "a malformed topic frame is not a stream contract break"
                )
            }
            other => panic!("expected an unhandled notification: {other:?}"),
        }
    }

    #[test]
    fn a_non_json_frame_is_ignored_rather_than_panicking() {
        assert!(matches!(classify_frame("not json"), Inbound::Unrecognized));
        assert!(matches!(classify_frame("[]"), Inbound::Unrecognized));
    }
}
