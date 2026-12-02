use crate::api::native_credentials::{
    attempt_current, native_expected, native_handshake, new_device_id, ticket_from_search,
    AttemptReceipt, ConnectSendError, HandshakeRequest, NativeAuthState, NativeIpc, NativeOutcome,
};
use crate::api::ExecApprovalApi;
use crate::api::TelecomApprovalApi;
use crate::components::sidebar::SystemAlert;
use crate::state::clarification::ClarificationBoard;
use crate::state::notifications::PendingApprovalView;
use futures::channel::{mpsc, oneshot};
use futures::{FutureExt, StreamExt};
use gloo_timers::future::TimeoutFuture;
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::Value;
use shared_ui_logic::connection::connector::AlephConnector;
use shared_ui_logic::connection::wasm::WasmConnector;
use shared_ui_logic::connection::{
    classify, stage_for_connect_error, ConnectionError, ConnectionFailure, FailureStage,
    OriginLiveness,
};
#[cfg(feature = "panel-modular")]
use shared_ui_logic::panel::discovery::{PanelDiscoveryState, SnapshotUpdate};
use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::sync::Mutex;

pub(crate) const RUNNING_SET_TOPIC: &str = "run.running_set_changed";

fn socket_attempt_current(
    state: DashboardState,
    receipt: &Option<AttemptReceipt>,
    url: &str,
) -> bool {
    attempt_current(receipt)
        && state
            .gateway_url
            .try_with_untracked(|current| current == url)
            == Some(true)
}

/// The socket loop and the optional QA ingress use the same receipt fence.
pub(crate) fn dispatch_received_notification(
    state: DashboardState,
    receipt: &Option<AttemptReceipt>,
    url: &str,
    value: &Value,
) -> bool {
    if !socket_attempt_current(state, receipt, url) {
        return false;
    }
    let event = match value.get("method").and_then(Value::as_str) {
        Some(aleph_protocol::jsonrpc::TOPIC_EVENT_METHOD) => {
            let Some(topic) = value.pointer("/params/topic").and_then(Value::as_str) else {
                return false;
            };
            GatewayEvent {
                topic: topic.to_string(),
                data: value
                    .pointer("/params/data")
                    .cloned()
                    .unwrap_or(Value::Null),
            }
        }
        Some(method) if method.starts_with("stream.") => GatewayEvent {
            topic: method.replacen("stream.", "run.", 1),
            data: value.get("params").cloned().unwrap_or(Value::Null),
        },
        _ => return false,
    };
    if event.topic == RUNNING_SET_TOPIC && state.current_connection_epoch().is_none() {
        return false;
    }
    state.dispatch_event(event);
    true
}

#[cfg(all(feature = "runtime-qa", target_arch = "wasm32"))]
fn publish_qa_reconnecting(epoch: u64) {
    use wasm_bindgen::JsCast;
    let Some(window) = web_sys::window() else {
        return;
    };
    let Some(performance) = window.performance() else {
        return;
    };
    let Some(origin) = js_sys::Reflect::get(&window, &"__alephPanelQaTimeOrigin".into())
        .ok()
        .and_then(|value| value.as_f64())
        .filter(|value| value.is_finite() && *value > 0.0)
    else {
        return;
    };
    let event = js_sys::Object::new();
    let _ = js_sys::Reflect::set(&event, &"connection_epoch".into(), &(epoch as f64).into());
    let _ = js_sys::Reflect::set(&event, &"browser_at_ms".into(), &performance.now().into());
    let _ = js_sys::Reflect::set(&event, &"browser_time_origin_ms".into(), &origin.into());
    if let Ok(callback) = js_sys::Reflect::get(&window, &"__alephPanelQaOnReconnecting".into())
        .and_then(|value| value.dyn_into::<js_sys::Function>())
    {
        let _ = callback.call1(&window, &event);
    }
}

/// QA builds retain two actual ingress receipts for a delayed-delivery probe.
/// Default builds expose no browser injection function.
#[cfg(all(feature = "runtime-qa", target_arch = "wasm32"))]
fn install_qa_ingress(state: DashboardState, receipt: Option<AttemptReceipt>, url: String) {
    use wasm_bindgen::closure::Closure;
    std::thread_local! {
        static INGRESS: std::cell::RefCell<Vec<Closure<dyn FnMut(String) -> bool>>> =
            const { std::cell::RefCell::new(Vec::new()) };
    }
    let Some(window) = web_sys::window() else {
        return;
    };
    if window.location().hostname().ok().as_deref() != Some("127.0.0.1") {
        return;
    }
    let callback = Closure::<dyn FnMut(String) -> bool>::new(move |raw: String| {
        let Ok(value) = serde_json::from_str(&raw) else {
            return false;
        };
        dispatch_received_notification(state, &receipt, &url, &value)
    });
    INGRESS.with(|callbacks| {
        let mut callbacks = callbacks.borrow_mut();
        if callbacks.len() == 2 {
            callbacks.remove(0);
        }
        callbacks.push(callback);
        let functions = js_sys::Array::new();
        callbacks.iter().for_each(|callback| {
            functions.push(callback.as_ref());
        });
        let _ = js_sys::Reflect::set(&window, &"__alephPanelQaIngress".into(), &functions);
    });
}

const WS_OPEN_TIMEOUT_MS: u32 = 8_000;
/// A/B requests emit no gateway event; mounted operator views sample this list.
const TELECOM_APPROVAL_POLL_MS: u32 = 4_000;

/// Releases the shared refresh gate even if a mounted view cancels its future.
struct TelecomRefreshGuard(Arc<AtomicBool>);
impl Drop for TelecomRefreshGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// Retry a transient failure only after this run proved operator capability.
/// A role refusal is always terminal until a reconnect starts a new run.
fn telecom_poll_continues(authorized: bool, outcome: &Option<Result<(), RpcFailure>>) -> bool {
    match outcome {
        None | Some(Ok(())) => true,
        Some(Err(error)) => {
            authorized && error.code != Some(aleph_protocol::jsonrpc::AUTH_REQUIRED)
        }
    }
}

/// How long a request will park waiting for the socket to finish connecting
/// before it is failed. Covers [`WS_OPEN_TIMEOUT_MS`] plus the `connect`
/// handshake round-trip, with headroom for one reconnect backoff.
const GATEWAY_READY_TIMEOUT_MS: u32 = 12_000;

/// Poll interval while parked. `is_connected` is a signal, and a parked request
/// has no reactive owner to subscribe with, so readiness is sampled.
const GATEWAY_READY_POLL_MS: u32 = 50;

/// Error text of a request that was **never put on the wire** because the socket
/// had not finished connecting.
///
/// Deliberately distinguishable from every verdict the server can return: this
/// says the question was never asked, so no caller may read it as an answer. It
/// is a shared constant rather than a transcription for the reason
/// [`crate::components::admin_refusal`] gives about `ADMIN_REQUIRED_MESSAGE` — a
/// reword must move every consumer in one edit.
pub const GATEWAY_NOT_READY: &str = "Gateway not ready: still connecting";

/// Whether a request may be sent now, must wait, or is waiting on a human.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GatewayReadiness {
    /// Authorized socket — send it.
    Ready,
    /// Connecting or reconnecting. Parking is right; failing is a lie.
    TooEarly,
    /// Walled behind the login prompt. No amount of waiting helps — only the
    /// user entering a credential does, and `TokenWall` owns the screen.
    Walled,
}

/// The transport's answer to "is this request too early, or is it hopeless?".
///
/// Extracted as a pure function because the whole defect it exists to stop is
/// invisible from inside `rpc_call`: the observable is a WS frame that either
/// does or does not appear, which is exactly what went unnoticed for every page
/// that loaded before the handshake. Same reason
/// [`crate::state::user_directory::should_fetch`] is a pure function.
///
/// Gates on `is_connected` and **not** on `rpc_tx.is_some()`. The two are not
/// interchangeable: `connect()` installs `rpc_tx` before it runs the handshake,
/// so a request admitted on the channel's existence alone would be written to an
/// unauthorized socket.
#[must_use]
pub const fn gateway_readiness(is_connected: bool, needs_token: bool) -> GatewayReadiness {
    if is_connected {
        GatewayReadiness::Ready
    } else if needs_token {
        GatewayReadiness::Walled
    } else {
        GatewayReadiness::TooEarly
    }
}

/// A failed RPC, as the wire reported it — or as this client manufactured it.
///
/// `code` is `Some` only when a real JSON-RPC error object carried one. Every
/// locally-minted failure (socket not up, send failed, response channel
/// closed, timeout) is `code: None`, so a caller branching on a code can
/// never mistake a transport hiccup for a server verdict — the same
/// "a refusal is not an answer" discipline [`GATEWAY_NOT_READY`] documents,
/// carried into the typed face.
///
/// Most consumers never see this type: [`DashboardState::rpc_call`] projects
/// it to `message` alone at exactly one site, so the ~150 `String`-error call
/// sites (and the `admin_refusal` classifier behind them) receive bytes
/// identical to what they always received. Callers that need the code — the
/// canvas conflict classifier is the one that forced this type into
/// existence — use [`DashboardState::rpc_call_with_code`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RpcFailure {
    /// The JSON-RPC `error.code`, when the server sent one.
    pub code: Option<i32>,
    /// The human/model-readable `error.message` (or the local failure text).
    pub message: String,
}

impl RpcFailure {
    /// A failure this client minted itself — never carries a code, by
    /// construction, so it can never impersonate a server verdict.
    pub(crate) fn local(message: impl Into<String>) -> Self {
        Self {
            code: None,
            message: message.into(),
        }
    }
}

/// Parse a JSON-RPC `error` member into an [`RpcFailure`].
///
/// Pure so the message loop's one parsing decision is unit-testable off the
/// wasm target. A code outside `i32` (not producible by the server, but the
/// wire is untrusted input) degrades to `None` rather than wrapping.
fn parse_rpc_error(error: &Value) -> RpcFailure {
    RpcFailure {
        code: error
            .get("code")
            .and_then(Value::as_i64)
            .and_then(|c| i32::try_from(c).ok()),
        message: error
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("Unknown error")
            .to_string(),
    }
}

// RPC request sent to the message loop
struct RpcRequest {
    id: String,
    method: String,
    params: Value,
    response_tx: oneshot::Sender<Result<Value, RpcFailure>>,
}

// Event received from Gateway
#[derive(Clone, Debug)]
pub struct GatewayEvent {
    pub topic: String,
    pub data: Value,
}

/// Terminal notifications cannot be partially drained after a local loss.
/// Generic SDK queues deliberately retain their separate newest-256 policy.
#[derive(Default)]
pub(crate) struct TerminalEventQueue {
    pending: std::collections::VecDeque<GatewayEvent>,
    bytes: usize,
    lost: bool,
}

impl TerminalEventQueue {
    const MAX_EVENTS: usize = 256;
    const MAX_BYTES: usize = 8 * 1024 * 1024;

    pub(crate) fn enqueue(&mut self, event: GatewayEvent) {
        if self.lost {
            return;
        }
        let bytes = terminal_event_serialized_bytes(&event);
        if self.pending.len() == Self::MAX_EVENTS
            || bytes
                .and_then(|bytes| self.bytes.checked_add(bytes))
                .is_none_or(|total| total > Self::MAX_BYTES)
        {
            self.clear();
            self.lost = true;
            return;
        }
        self.bytes += bytes.unwrap();
        self.pending.push_back(event);
    }

    pub(crate) fn drain(&mut self) -> Result<Vec<GatewayEvent>, String> {
        if std::mem::take(&mut self.lost) {
            return Err("Terminal event coverage lost".into());
        }
        self.bytes = 0;
        Ok(self.pending.drain(..).collect())
    }

    pub(crate) fn clear(&mut self) {
        self.pending.clear();
        self.bytes = 0;
        self.lost = false;
    }
}

fn terminal_event_serialized_bytes(event: &GatewayEvent) -> Option<usize> {
    #[derive(serde::Serialize)]
    struct Payload<'a> {
        topic: &'a str,
        data: &'a Value,
    }
    struct Counter(usize);
    impl std::io::Write for Counter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 = self
                .0
                .checked_add(bytes.len())
                .ok_or_else(|| std::io::Error::other("Terminal event size overflow"))?;
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut counter = Counter(0);
    serde_json::to_writer(
        &mut counter,
        &Payload {
            topic: &event.topic,
            data: &event.data,
        },
    )
    .ok()?;
    Some(counter.0)
}

// Event handler callback type
type EventHandler = Arc<dyn Fn(GatewayEvent) + Send + Sync>;

/// localStorage key holding the legacy shared Gateway token. Kept for backward
/// compatibility with old `?token=` links and manually-entered tokens.
/// This is a key name, not a credential value.
// rust-doctor-disable-next-line hardcoded-secrets
#[cfg(target_arch = "wasm32")]
const GATEWAY_LEGACY_TOKEN_KEY: &str = "aleph_gateway_token";

/// localStorage key holding the long-lived device token issued after a
/// bootstrap ticket is exchanged.
/// This is a key name, not a credential value.
// rust-doctor-disable-next-line hardcoded-secrets
#[cfg(target_arch = "wasm32")]
const GATEWAY_DEVICE_TOKEN_KEY: &str = "aleph_device_token";

/// Credentials to present during the `connect` handshake.
/// Priority: bootstrap ticket (one-time) > device token > legacy shared token.
#[derive(Debug, Default, Clone)]
struct ConnectCredentials {
    bootstrap_ticket: Option<String>,
    device_token: Option<String>,
    legacy_token: Option<String>,
}

impl ConnectCredentials {
    fn is_empty(&self) -> bool {
        self.bootstrap_ticket.is_none()
            && self.device_token.is_none()
            && self.legacy_token.is_none()
    }
}

/// Read credentials to present at the `connect` handshake.
/// `?bt=` and `?token=` URL queries win over persisted localStorage values.
#[cfg(target_arch = "wasm32")]
fn read_connect_credentials() -> ConnectCredentials {
    let win = match web_sys::window() {
        Some(w) => w,
        None => return ConnectCredentials::default(),
    };

    let search = win.location().search().unwrap_or_default();
    let bootstrap_ticket = parse_query_param(&search, "bt=");
    let url_legacy_token = parse_query_param(&search, "token=");

    let storage = win.local_storage().ok().flatten();

    let device_token = storage
        .as_ref()
        .and_then(|s| s.get_item(GATEWAY_DEVICE_TOKEN_KEY).ok().flatten())
        .filter(|v| !v.is_empty());

    let legacy_token = url_legacy_token.or_else(|| {
        storage
            .as_ref()
            .and_then(|s| s.get_item(GATEWAY_LEGACY_TOKEN_KEY).ok().flatten())
            .filter(|v| !v.is_empty())
    });

    ConnectCredentials {
        bootstrap_ticket,
        device_token,
        legacy_token,
    }
}

/// Extract a query parameter value from a `?a=1&b=2…` query string.
/// The values we care about (`aleph-…` tokens) contain no URL-special
/// characters, so no percent-decoding is needed. Machine-format, regex-free.
#[cfg(target_arch = "wasm32")]
fn parse_query_param(search: &str, prefix: &str) -> Option<String> {
    let q = search.strip_prefix('?').unwrap_or(search);
    q.split('&')
        .find_map(|pair| pair.strip_prefix(prefix))
        .filter(|v| !v.is_empty())
        .map(std::string::ToString::to_string)
}

/// Drop listed query params from a `?…` string, returning the remaining query
/// (no leading `?`). Empty when all params were stripped.
///
/// Deliberately **not** cfg-gated. It used to be `cfg(any(wasm32, test))`, but
/// `views::memory` imports it unconditionally — so the host (non-wasm, non-test)
/// build of this crate did not compile, which in turn meant `cargo test -p
/// aleph-panel` could not build the lib and **every host unit test in this crate
/// silently stopped running**. Pure string logic has no reason to be gated.
pub(crate) fn strip_params(search: &str, prefixes: &[&str]) -> String {
    let q = search.strip_prefix('?').unwrap_or(search);
    q.split('&')
        .filter(|pair| !pair.is_empty() && !prefixes.iter().any(|prefix| pair.starts_with(prefix)))
        .collect::<Vec<_>>()
        .join("&")
}

/// What kind of credential the operator just pasted into the login wall.
///
/// The three prefixes are the wire contract with the server (`aleph-bt-*` is
/// minted by `gateway.ticket.create` / `aleph-server pair`, `aleph-dt-*` by the
/// bootstrap exchange, bare `aleph-*` is the shared token), so classification is
/// a pure prefix match — kept in one place because getting it wrong sends the
/// value in the wrong `connect` field and the server rejects a perfectly good
/// credential.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub(crate) enum SubmittedCredential {
    /// One-time pairing ticket. Not persisted: it is consumed by the very next
    /// `connect`, which hands back a device token to persist instead.
    BootstrapTicket,
    /// Long-lived per-device token from a previous pairing.
    DeviceToken,
    /// Legacy shared Gateway token.
    SharedToken,
}

pub(crate) fn classify_credential(token: &str) -> SubmittedCredential {
    if token.starts_with("aleph-bt-") {
        SubmittedCredential::BootstrapTicket
    } else if token.starts_with("aleph-dt-") {
        SubmittedCredential::DeviceToken
    } else {
        SubmittedCredential::SharedToken
    }
}

/// Rewrite the query string to carry a bootstrap ticket, preserving any other
/// params. Returns the query without a leading `?`.
///
/// A pasted ticket takes the same route as a scanned QR (`?bt=`) instead of
/// getting its own storage + handshake path: one credential, one code path.
/// Stale `token=` / `bt=` values are dropped first, since
/// `read_connect_credentials` prefers the URL over localStorage and an expired
/// leftover would shadow what the operator just typed.
// Only `submit_token`'s wasm arm calls it (the host build has no `location`),
// but the logic is pure so it stays compiled and unit-tested on the host.
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub(crate) fn query_with_bootstrap_ticket(search: &str, ticket: &str) -> String {
    let remaining = strip_params(search, &["token=", "bt="]);
    if remaining.is_empty() {
        format!("bt={ticket}")
    } else {
        format!("{remaining}&bt={ticket}")
    }
}

/// Persist a validated device token so refreshes / reconnects stay authorized.
#[cfg(target_arch = "wasm32")]
fn persist_device_token(token: &str) {
    if let Some(s) = web_sys::window().and_then(|w| w.local_storage().ok().flatten()) {
        if let Err(e) = s.set_item(GATEWAY_DEVICE_TOKEN_KEY, token) {
            // Silent failure here used to surface as the user logging back in
            // on every reload ("Aleph keeps forgetting my token"). Log so
            // the dev console shows the real cause (full / private mode /
            // disabled storage) and the boot flow can react.
            web_sys::console::warn_1(
                &format!("localStorage write failed for device token: {e:?}").into(),
            );
        }
    }
}

/// Persist a validated legacy shared token for backward compatibility.
#[cfg(target_arch = "wasm32")]
fn persist_legacy_token(token: &str) {
    if let Some(s) = web_sys::window().and_then(|w| w.local_storage().ok().flatten()) {
        if let Err(e) = s.set_item(GATEWAY_LEGACY_TOKEN_KEY, token) {
            web_sys::console::warn_1(
                &format!("localStorage write failed for legacy token: {e:?}").into(),
            );
        }
    }
}

/// Scrub `?token=` and `?bt=` from the address bar (no reload) once the
/// credential is safely in localStorage. No-op when the query carries neither.
#[cfg(target_arch = "wasm32")]
fn scrub_credentials_from_url() {
    let Some(win) = web_sys::window() else { return };
    let Ok(search) = win.location().search() else {
        return;
    };
    if !search.contains("token=") && !search.contains("bt=") {
        return;
    }
    let Ok(history) = win.history() else { return };
    let pathname = win
        .location()
        .pathname()
        .unwrap_or_else(|_| "/".to_string());
    let remaining = strip_params(&search, &["token=", "bt="]);
    let new_url = if remaining.is_empty() {
        pathname
    } else {
        format!("{pathname}?{remaining}")
    };
    let _ = history.replace_state_with_url(&wasm_bindgen::JsValue::NULL, "", Some(&new_url));
}

/// Navigate to `?bt=<ticket>`, which reloads the page so the fresh `connect`
/// presents the pairing ticket — the same route a scanned QR takes.
#[cfg(target_arch = "wasm32")]
fn redirect_with_bootstrap_ticket(ticket: &str) {
    if let Some(w) = web_sys::window() {
        let search = w.location().search().unwrap_or_default();
        let _ = w
            .location()
            .set_search(&query_with_bootstrap_ticket(&search, ticket));
    }
}

/// Reload after persisting a credential.
///
/// Stale `?token=` / `?bt=` are dropped from the URL **first**:
/// `read_connect_credentials` prefers the URL over localStorage, so an expired
/// link would otherwise shadow what the operator just entered and re-trip the
/// login wall on every reload.
#[cfg(target_arch = "wasm32")]
fn scrub_credentials_and_reload() {
    scrub_credentials_from_url();
    if let Some(w) = web_sys::window() {
        let _ = w.location().reload();
    }
}

/// Drop all persisted credentials. Called when authentication is rejected so
/// the login box starts empty on the next load.
#[cfg(target_arch = "wasm32")]
fn clear_credentials() {
    if let Some(s) = web_sys::window().and_then(|w| w.local_storage().ok().flatten()) {
        let _ = s.remove_item(GATEWAY_DEVICE_TOKEN_KEY);
        let _ = s.remove_item(GATEWAY_LEGACY_TOKEN_KEY);
    }
}

/// Drop only the legacy shared token.
#[cfg(target_arch = "wasm32")]
fn clear_legacy_token() {
    if let Some(s) = web_sys::window().and_then(|w| w.local_storage().ok().flatten()) {
        let _ = s.remove_item(GATEWAY_LEGACY_TOKEN_KEY);
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn clear_legacy_token() {}

#[cfg(not(target_arch = "wasm32"))]
fn read_connect_credentials() -> ConnectCredentials {
    ConnectCredentials::default()
}

#[cfg(not(target_arch = "wasm32"))]
fn persist_device_token(_token: &str) {}

#[cfg(not(target_arch = "wasm32"))]
fn persist_legacy_token(_token: &str) {}

#[cfg(not(target_arch = "wasm32"))]
fn clear_credentials() {}

#[cfg(not(target_arch = "wasm32"))]
fn scrub_credentials_from_url() {}

#[cfg(not(target_arch = "wasm32"))]
fn redirect_with_bootstrap_ticket(_ticket: &str) {}

#[cfg(not(target_arch = "wasm32"))]
fn scrub_credentials_and_reload() {}

enum Handshake {
    Authorized,
    /// A newer attempt, a disconnect or an endpoint change owns the state;
    /// this attempt must touch nothing.
    Superseded,
    NeedsToken {
        was_rejected: bool,
    },
    Failed(ConnectionFailure),
}

/// App-lifetime subscriptions required before reconnect snapshots can run.
const BASE_TOPICS: [&str; 4] = [
    "config.**",
    "alerts.**",
    "approval.**",
    "stream.running_set_changed",
];

/// One subscription as the ledger files it: a topic pattern and the topics
/// carved out of it (`aleph_protocol::TopicCarveOut`). The carve-out is part
/// of the key — the phone's `stream.*` minus reasoning and the wide chat's
/// plain `stream.*` are two subscriptions, not one.
const CHAT_STREAM_TOPIC: &str = "stream.*";
type LedgerEntry = (String, Vec<String>);

/// `BASE_TOPICS` ∪ ledger, deduplicated and ordered.
///
/// Pure so the "a reconnect must not narrow the socket" rule is testable on the
/// host without a websocket.
fn replay_set(ledger: &BTreeSet<LedgerEntry>) -> Vec<LedgerEntry> {
    let mut all: BTreeSet<LedgerEntry> = ledger.clone();
    for base in BASE_TOPICS {
        all.insert((base.to_string(), Vec::new()));
    }
    all.into_iter().collect()
}

/// The `events.subscribe` / `events.unsubscribe` params for one entry.
fn topics_request(pattern: &str, except: &[String]) -> Value {
    serde_json::to_value(aleph_protocol::TopicsRequest::new(
        vec![pattern.to_string()],
        except.to_vec(),
    ))
    .unwrap_or(Value::Null)
}

/// Re-subscribe every replayed entry through `subscribe`, carve-out included,
/// and return the ones that failed with the error. The reconnect handler's
/// whole replay step: a carve-out that is filed in the ledger but not re-sent
/// here would vanish on the first reconnect and the phone would be back to
/// receiving every reasoning frame.
async fn replay_subscriptions<F, Fut>(
    entries: Vec<LedgerEntry>,
    mut subscribe: F,
) -> Vec<(String, String)>
where
    F: FnMut(String, Value) -> Fut,
    Fut: std::future::Future<Output = Result<Value, String>>,
{
    // Each replay can finish independently while another RPC is pending.
    let pending: Vec<_> = entries
        .into_iter()
        .map(|(pattern, except)| {
            let request = subscribe(pattern.clone(), topics_request(&pattern, &except));
            async move { request.await.map_err(|e| (pattern, e)) }
        })
        .collect();
    futures::future::join_all(pending)
        .await
        .into_iter()
        .filter_map(Result::err)
        .collect()
}

/// Why a `subscribe_topic` call did not end with the entry in the ledger.
#[derive(Clone, Debug, PartialEq, Eq)]
enum SubscribeError {
    /// The RPC itself failed (server verdict or local transport failure).
    Rpc(RpcFailure),
    /// The RPC succeeded, but on a socket that is no longer the current one
    /// (reconnected, or dropped, while the reply was in flight). The reply
    /// says nothing about the new socket's server-side filter.
    Superseded,
}

impl SubscribeError {
    /// The message handed back to `String`-error callers.
    fn into_message(self) -> String {
        match self {
            Self::Rpc(failure) => failure.message,
            Self::Superseded => "Connection changed during subscribe".to_string(),
        }
    }
}

/// Send one `events.subscribe` (`call`) and file `entry` in `ledger` **only
/// if it succeeded on the connection it was issued on**.
///
/// The ledger is what a reconnect replays, so it must mean "the server
/// accepted this" - never "someone asked for this". Filing before the RPC
/// (the previous shape) made a timed-out or rejected subscribe look
/// subscribed forever: the replay re-offered it without anyone knowing it had
/// never worked, and a `connected` socket silently lacked `approval.**`.
///
/// `epoch_then` is the `connection_epoch` captured after the socket was ready
/// and before the request went out; `current_epoch` yields the epoch now, or
/// `None` while disconnected. Anything but an exact match is `Superseded` and
/// leaves the ledger alone. Pure over its inputs so the host tests drive it
/// without a websocket.
async fn subscribe_recorded<Fut>(
    ledger: &Mutex<BTreeSet<LedgerEntry>>,
    entry: LedgerEntry,
    epoch_then: u64,
    current_epoch: impl FnOnce() -> Option<u64>,
    call: Fut,
) -> Result<(), SubscribeError>
where
    Fut: std::future::Future<Output = Result<Value, RpcFailure>>,
{
    call.await.map_err(SubscribeError::Rpc)?;
    if current_epoch() != Some(epoch_then) {
        return Err(SubscribeError::Superseded);
    }
    ledger
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(entry);
    Ok(())
}

/// One console line per subscribe attempt: the topic pattern and an outcome
/// KIND (`ok`, `error (server|local|superseded)`). Deliberately never the
/// error message, params, URL or any credential - a server message may echo
/// them.
fn subscribe_diagnostic(topic: &str, result: &Result<(), SubscribeError>) -> String {
    let outcome = match result {
        Ok(()) => "ok",
        Err(SubscribeError::Rpc(f)) if f.code.is_some() => "error (server)",
        Err(SubscribeError::Rpc(_)) => "error (local)",
        Err(SubscribeError::Superseded) => "error (superseded)",
    };
    format!("events.subscribe {topic}: {outcome}")
}

#[cfg(target_arch = "wasm32")]
fn log_subscribe_diagnostic(topic: &str, result: &Result<(), SubscribeError>) {
    let line = subscribe_diagnostic(topic, result);
    if result.is_ok() {
        web_sys::console::log_1(&line.into());
    } else {
        web_sys::console::warn_1(&line.into());
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn log_subscribe_diagnostic(topic: &str, result: &Result<(), SubscribeError>) {
    // No console off the wasm target; build the line so the formatter stays
    // exercised (and not dead code) on the host.
    let _ = subscribe_diagnostic(topic, result);
}

/// Responses the message loop is still waiting for, keyed by JSON-RPC id.
type PendingRpcs = HashMap<String, oneshot::Sender<Result<Value, RpcFailure>>>;

/// File `response_tx` under `id` **before** the request goes on the wire, then
/// send it; a failed send un-files it and answers the caller with `on_error`.
///
/// Registering first makes "a reply can never arrive for an id nobody is
/// waiting for" true by construction instead of by the loop's current shape
/// (the stream is only polled after this returns). A reply that did find no
/// entry is dropped without a trace and the caller then waits out the 30 s
/// ceiling in `send_rpc` — and every `events.subscribe` queued behind it with
/// it. `send` receives the map so the order is assertable off the wasm target.
async fn send_tracked<E, Fut>(
    pending: &mut PendingRpcs,
    id: String,
    response_tx: oneshot::Sender<Result<Value, RpcFailure>>,
    send: impl FnOnce(&PendingRpcs) -> Fut,
    on_error: impl FnOnce(E) -> RpcFailure,
) where
    Fut: std::future::Future<Output = Result<(), E>>,
{
    pending.insert(id.clone(), response_tx);
    let sending = send(pending);
    if let Err(e) = sending.await {
        if let Some(tx) = pending.remove(&id) {
            let _ = tx.send(Err(on_error(e)));
        }
    }
}

/// Whether an approval-pending seed fetched at (`epoch_then`, `edits_then`) may
/// still be applied at (`epoch_now`, `edits_now`). The seed runs off the
/// subscription path now, so it can land after the socket was replaced (a list
/// read from a dead connection) or after an `approval.*` event already
/// refetched a newer list (the seed would overwrite it with an older one).
const fn approval_seed_applies(
    epoch_then: u64,
    epoch_now: u64,
    edits_then: u64,
    edits_now: u64,
) -> bool {
    epoch_then == epoch_now && edits_then == edits_now
}

type PtyCoverageRpc = dyn Fn(&'static str, Value) -> futures::future::LocalBoxFuture<'static, Result<Value, String>>
    + Send
    + Sync;

#[derive(Clone)]
pub(crate) struct PtyCoverageIo {
    rpc: Arc<PtyCoverageRpc>,
    schedule: Arc<dyn Fn(PtyCoverageWork) + Send + Sync>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PtyCoverageStatus {
    Absent,
    Unconfirmed,
    Confirmed,
}

/// Exact-topic coverage belongs to one connection epoch, not a mounted tab.
struct PtyTopicCoverage {
    state: DashboardState,
    epoch: u64,
    topic: &'static str,
    owners: AtomicUsize,
    effect: futures::lock::Mutex<PtyCoverageStatus>,
    ledger: Arc<Mutex<BTreeSet<LedgerEntry>>>,
    io: PtyCoverageIo,
}

/// A confirmed upstream subscription and the epoch that actually established it.
pub(crate) struct PtyTopicLease {
    coverage: Arc<PtyTopicCoverage>,
}

impl PtyTopicLease {
    pub(crate) fn epoch(&self) -> u64 {
        self.coverage.epoch
    }
}

impl Drop for PtyTopicLease {
    fn drop(&mut self) {
        if self.coverage.owners.fetch_sub(1, Ordering::AcqRel) == 1 {
            (self.coverage.io.schedule)(PtyCoverageWork::Release(self.coverage.clone()));
        }
    }
}

// Work owns the reservation until the RPC finishes, even if its caller cancels.
// Neither this work nor its unscoped executor retains a reactive Owner.
enum PtyCoverageWork {
    Acquire {
        lease: PtyTopicLease,
        reply: oneshot::Sender<Result<PtyTopicLease, String>>,
    },
    Release(Arc<PtyTopicCoverage>),
}

impl PtyCoverageWork {
    async fn run(self) -> Result<(), String> {
        match self {
            Self::Acquire { lease, reply } => {
                let result = lease.coverage.confirm().await.map(|()| lease);
                // An abandoned receiver drops any delivered lease here.
                let _ = reply.send(result);
                Ok(())
            }
            Self::Release(coverage) => coverage.release().await,
        }
    }
}

impl PtyTopicCoverage {
    fn is_current(&self) -> bool {
        self.state.current_connection_epoch() == Some(self.epoch)
    }

    async fn confirm(&self) -> Result<(), String> {
        let mut status = self.effect.lock().await;
        if !self.is_current() {
            return Err("PTY connection superseded".into());
        }
        if *status != PtyCoverageStatus::Confirmed {
            // An ambiguous reply is not confirmation; final release still pairs
            // a request which may already have reached the server.
            *status = PtyCoverageStatus::Unconfirmed;
            (self.io.rpc)("events.subscribe", topics_request(self.topic, &[])).await?;
            if !self.is_current() {
                return Err("PTY connection superseded".into());
            }
            *status = PtyCoverageStatus::Confirmed;
        }
        Ok(())
    }

    async fn release(&self) -> Result<(), String> {
        let mut status = self.effect.lock().await;
        if !self.is_current()
            || self.owners.load(Ordering::Acquire) != 0
            || self
                .ledger
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains(&(self.topic.into(), Vec::new()))
            || *status == PtyCoverageStatus::Absent
        {
            return Ok(());
        }
        // Keep this gate until the actual unsubscribe finishes. A new owner
        // waits here and confirms coverage again, including on RPC error.
        *status = PtyCoverageStatus::Absent;
        (self.io.rpc)("events.unsubscribe", topics_request(self.topic, &[])).await?;
        Ok(())
    }
}

fn is_pty_topic(topic: &str) -> bool {
    matches!(topic, "pty.screen" | "pty.exit")
}

#[cfg(feature = "panel-modular")]
type TerminalMutationScope = (
    (u64, u64),
    Arc<shared_ui_logic::terminal_mutation::TerminalMutationCoordinator>,
);

#[derive(Clone, Copy)]
pub struct DashboardState {
    pub is_connected: RwSignal<bool>,
    pub reconnect_count: RwSignal<u32>,
    pub gateway_url: RwSignal<String>,
    pub connection_error: RwSignal<Option<String>>,
    pub is_reconnecting: RwSignal<bool>,
    /// Latched true on the first successful connect handshake; never reset.
    /// Lets the boot gate disengage and the service gate engage — two
    /// surfaces that differ only in "have we ever been live?".
    pub has_connected_once: RwSignal<bool>,
    /// Bumped once per authorized handshake before the socket is marked
    /// connected. Server sequence baselines are scoped to this epoch.
    pub connection_epoch: RwSignal<u64>,
    recovery_subscriptions_epoch: RwSignal<Option<u64>>,
    #[cfg(feature = "panel-modular")]
    pub panel_discovery: RwSignal<PanelDiscoveryState>,
    // A route can replace PanelShell but not this dashboard. Only in-flight
    // operations retain older project scopes after the current scope changes.
    #[cfg(feature = "panel-modular")]
    pub(crate) terminal_mutations: StoredValue<Mutex<Option<TerminalMutationScope>>>,

    // Phase 3: Channel to send RPC requests to message loop
    rpc_tx: StoredValue<Option<mpsc::UnboundedSender<RpcRequest>>>,
    next_id: StoredValue<Arc<Mutex<u64>>>,

    // Phase 3: Event handling
    event_handlers: StoredValue<Arc<Mutex<Vec<Option<EventHandler>>>>>,

    /// Ledger of every topic pattern currently subscribed on behalf of this
    /// client, maintained by `subscribe_topic` / `unsubscribe_topic` (the two
    /// sole entry points).
    ///
    /// Subscriptions are **per-socket**: a reconnect opens a fresh `conn_id`
    /// whose gateway-side filter starts empty, and an empty filter means
    /// "receive everything" (`gateway/handlers/events.rs::should_receive`,
    /// `None => true`). So the replay after a reconnect does not merely restore
    /// — whatever it replays *narrows* the socket to exactly that set. Replaying
    /// a hardcoded list therefore silently kills every topic not on it; that is
    /// how `stream.*` / `team.*` used to die after the first reconnect while the
    /// connection indicator stayed green (component subscriptions are
    /// mount-only, and `ChatView` is never unmounted).
    ///
    /// The ledger is the single source for "what is this client subscribed to",
    /// so a new subscription site can never again forget to register itself for
    /// replay. It records only subscriptions the server **accepted** on the
    /// connection they were issued on (`subscribe_recorded`); there is
    /// deliberately no separate "intent" set - a failed subscribe is reported
    /// to its caller instead of being silently retried by the next replay.
    subscribed_topics: StoredValue<Arc<Mutex<BTreeSet<LedgerEntry>>>>,
    chat_stream_epoch: StoredValue<Option<u64>>,
    // Only the two exact PTY topics; stale epochs are replaced, never replayed.
    pty_topic_coverage: StoredValue<Arc<Mutex<HashMap<&'static str, Arc<PtyTopicCoverage>>>>>,

    // Channel for stopping the message loop
    disconnect_tx: StoredValue<Option<oneshot::Sender<()>>>,

    /// System alert state bus
    pub alerts: RwSignal<HashMap<String, SystemAlert>>,

    /// Alert subscription ID for cleanup
    alert_subscription_id: StoredValue<Option<usize>>,

    /// Pending operator-approval requests rendered by the `NotificationCenter`
    /// with inline allow-once / allow-session / deny buttons. Sourced from the
    /// `exec.approvals.pending` RPC; `approval.**` events trigger a refetch
    /// (see `setup_approval_subscriptions`).
    pub pending_approvals: RwSignal<Vec<PendingApprovalView>>,

    /// Pending telecom A/B approvals (`telecom.approval.pending`), rendered as
    /// `TelecomApprovalCard`s next to the exec approvals. Operator-only on the
    /// server; any fetch failure (e.g. `AUTH_REQUIRED` for a non-operator)
    /// collapses to an empty list rather than an error surface.
    pub pending_telecom_approvals:
        RwSignal<Vec<crate::state::telecom_approvals::TelecomApprovalView>>,
    /// One RPC at a time across mount polling, open refresh and event refresh.
    telecom_refresh_in_flight: StoredValue<Arc<AtomicBool>>,

    /// Approval subscription ID for cleanup.
    approval_subscription_id: StoredValue<Option<usize>>,

    /// Questions the agent is parked on (`ask_user`), rendered as inline cards
    /// in the conversation that is waiting. Pushed live by the `stream.ask_user`
    /// frame (`views::chat::events`) and seeded from `clarification.pending`
    /// when the chat surface mounts, so a reload mid-question still finds the
    /// blocked tool. Lives here — not on `ChatState` — because a question can
    /// belong to a background conversation whose `ChatState` isn't mounted.
    ///
    /// The board owns the live questions, the answers staged for them and
    /// the fences that keep a late frame from resurrecting a request that
    /// already ended. A snapshot replaces what it knows; a push only
    /// notifies.
    pub clarifications: RwSignal<ClarificationBoard>,

    // The `connect` response's `role` is DELIBERATELY not kept (2026-08-07).
    // It had exactly one reader, `is_operator()`, which had exactly one
    // consuming view — the cluster settings page — and a client-captured role
    // cannot be an enforcement point: it is stamped once at handshake, and
    // `handlers::users::restamp_live_connections` can promote or demote that
    // same live connection without telling the client, so the cached value is
    // wrong in both directions after a `users.update`. Authorization is
    // server-side (`method_admin.rs` for RPCs, `event_scope.rs` for topics);
    // a surface that a member may not use now learns so from the refusal it
    // gets back. Do not reintroduce this field to hide admin UI — that is the
    // same gate under a new name.
    /// True when the `connect` response reported `needs_token` — a remote
    /// connection without a valid Gateway token. Drives the full-screen login
    /// wall (token box). False for loopback / authorized connections.
    pub needs_token: RwSignal<bool>,

    /// True when `needs_token` was triggered by a rejected (stale/rotated)
    /// token rather than a first-time connection. Set by the `NeedsToken`
    /// handshake outcome before `clear_gateway_token()` erases the evidence.
    /// Read by `TokenWall` to select the appropriate instruction copy.
    pub token_was_rejected: RwSignal<bool>,

    /// Typed classification of the latest connection failure. Single source of
    /// truth; `connection_error` (String) is derived from it for legacy readers.
    pub connection_failure: RwSignal<Option<ConnectionFailure>>,

    /// Gateway-verified User of the current native connection. Set only by a
    /// `NativeOutcome::Protected` of the *current* connect attempt (after the
    /// Gateway accepted `connect` and the credential was stored). `None` in a
    /// plain browser, for the credentialless loopback compat connect, on every
    /// new attempt, on disconnect and on drop. Never derived from the URL or
    /// `localStorage`.
    pub protected_user: RwSignal<Option<String>>,

    /// Private native handshake state (attempt fence, in-memory bootstrap
    /// ticket). Not exposed: it can hold a one-shot ticket.
    native_auth: StoredValue<Arc<NativeAuthState>>,
}

/// Build the gateway WS URL from a page protocol + host. `https:` ⇒ `wss://`.
/// Plain `http:` is only allowed for a loopback host (zero-config desktop);
/// a remote `http:` page is refused (`Err`) so the Panel never opens a
/// plaintext socket to a remote gateway.
///
/// The sole non-test caller (`derive_gateway_url`) is `wasm32`-gated (it reads
/// `web_sys::window()`), so a host-target build with tests excluded sees this
/// as dead — hence the cfg-scoped allow. On `wasm32` (the panel's real build)
/// it is live.
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
fn ws_url_for(protocol: &str, host: &str) -> Result<String, ()> {
    if protocol == "https:" {
        return Ok(format!("wss://{host}/ws"));
    }
    let host_only = host.split(':').next().unwrap_or(host);
    let is_loopback = host_only == "127.0.0.1" || host_only == "::1" || host_only == "localhost";
    if is_loopback {
        Ok(format!("ws://{host}/ws"))
    } else {
        Err(())
    }
}

/// Derive the Gateway WebSocket URL from the current page location.
/// Same-origin (Panel UI and Gateway share a port). Remote-over-http is
/// refused — callers must surface an "insecure transport, use https" error.
fn derive_gateway_url() -> String {
    #[cfg(target_arch = "wasm32")]
    {
        if let Some(window) = web_sys::window() {
            let location = window.location();
            if let (Ok(protocol), Ok(host)) = (location.protocol(), location.host()) {
                match ws_url_for(&protocol, &host) {
                    Ok(url) => return url,
                    Err(()) => {
                        web_sys::console::error_1(
                            &"Aleph Panel: refusing insecure transport — open this Panel over https"
                                .into(),
                        );
                        // Non-connectable sentinel; connect() treats an empty
                        // URL as a typed ConnectionFailure and opens no socket.
                        return String::new();
                    }
                }
            }
        }
        "ws://127.0.0.1:18790/ws".to_string()
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        "ws://127.0.0.1:18790/ws".to_string()
    }
}

/// How long to wait for the liveness probe before giving up on it. Only ever
/// paid on a failed connect, and only when the socket died before OPEN. A live
/// origin answers in milliseconds and a dead one refuses immediately; this cap
/// exists solely so a *hung* origin can't reintroduce a long stall.
#[cfg(target_arch = "wasm32")]
const ORIGIN_PROBE_TIMEOUT_MS: u32 = 3_000;

/// Ask the page's own origin whether any HTTP server is still there.
///
/// The WebSocket cannot answer this: a refused TCP connect and a `403` on the
/// upgrade both surface as `error` + `close(1006)` with no reason. Without
/// this second question the Panel would tell someone whose server is simply
/// not running that "the server is running but refused this connection".
///
/// Any HTTP response counts as alive — `fetch` only rejects on a network-level
/// failure, so even a 404 proves something is listening.
#[cfg(target_arch = "wasm32")]
async fn probe_origin_liveness() -> OriginLiveness {
    use wasm_bindgen_futures::JsFuture;

    let Some(window) = web_sys::window() else {
        return OriginLiveness::Unknown;
    };
    let Ok(origin) = window.location().origin() else {
        return OriginLiveness::Unknown;
    };
    // Cache-bust: a cached 200 would happily "prove" a server that died.
    let url = format!(
        "{origin}/health?_aleph_probe={}",
        js_sys::Date::now() as u64
    );
    let fetch = JsFuture::from(window.fetch_with_str(&url));

    use futures::future::{select, Either};
    match select(Box::pin(fetch), TimeoutFuture::new(ORIGIN_PROBE_TIMEOUT_MS)).await {
        Either::Left((Ok(_), _)) => OriginLiveness::Serving,
        Either::Left((Err(_), _)) => OriginLiveness::Silent,
        // No answer in time. We did not establish liveness, so we must not
        // claim it — but we also did not prove absence.
        Either::Right(((), _)) => OriginLiveness::Unknown,
    }
}

#[cfg(not(target_arch = "wasm32"))]
async fn probe_origin_liveness() -> OriginLiveness {
    OriginLiveness::Unknown
}

/// Stable per-Panel identity for device-tier pairing (G2/G3). The `device_id`
/// is a random handle generated once and kept in `localStorage`; the
/// `device_name` is a friendly label derived from the user agent. Sent in the
/// `connect` handshake so the gateway can look up / assign this device's
/// permission tier. The local (loopback) desktop App is always operator
/// regardless of this id, so it never lands in the device store.
#[cfg(target_arch = "wasm32")]
fn panel_device_identity() -> (String, String) {
    const KEY: &str = "aleph_device_id";
    let storage = web_sys::window().and_then(|w| w.local_storage().ok().flatten());
    let device_id = storage
        .as_ref()
        .and_then(|s| s.get_item(KEY).ok().flatten())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| {
            let id = format!(
                "panel-{:x}-{:x}",
                js_sys::Date::now() as u64,
                (js_sys::Math::random() * 1.0e9) as u64
            );
            if let Some(s) = storage.as_ref() {
                let _ = s.set_item(KEY, &id);
            }
            id
        });
    let device_name = web_sys::window()
        .map(|w| w.navigator())
        .and_then(|n| n.user_agent().ok())
        .map(|ua| friendly_device_name(&ua))
        .unwrap_or_else(|| "Panel".to_string());
    (device_id, device_name)
}

#[cfg(not(target_arch = "wasm32"))]
fn panel_device_identity() -> (String, String) {
    (String::new(), "Panel".to_string())
}

/// `window.location.search`, or empty off-browser.
#[cfg(target_arch = "wasm32")]
fn location_search() -> String {
    web_sys::window()
        .and_then(|w| w.location().search().ok())
        .unwrap_or_default()
}

#[cfg(not(target_arch = "wasm32"))]
fn location_search() -> String {
    String::new()
}

/// Friendly device label for the native handshake. Unlike
/// `panel_device_identity` it reads/writes no `localStorage` (the native device
/// id comes from the keyring or is minted in memory).
#[cfg(target_arch = "wasm32")]
fn native_device_name() -> String {
    web_sys::window()
        .map(|w| w.navigator())
        .and_then(|n| n.user_agent().ok())
        .map(|ua| friendly_device_name(&ua))
        .unwrap_or_else(|| "Panel".to_string())
}

#[cfg(not(target_arch = "wasm32"))]
fn native_device_name() -> String {
    "Panel".to_string()
}

/// This Panel's `device_id`, or `None` before it has ever paired.
///
/// Exposed so the paired-device roster can mark which row is *this* browser.
/// Comparison happens client-side on purpose: the server would have to thread
/// connection identity into a pure-I/O handler to answer the same question, and
/// the client already knows. Now that revoking closes the device's live sessions
/// immediately, "am I about to log myself out?" is a question the operator must
/// be able to answer before clicking.
#[must_use]
pub(crate) fn local_device_id() -> Option<String> {
    let (id, _) = panel_device_identity();
    Some(id).filter(|s| !s.is_empty())
}

/// Best-effort "Browser on OS" label from a user-agent string.
#[cfg(target_arch = "wasm32")]
fn friendly_device_name(ua: &str) -> String {
    let browser = if ua.contains("Edg") {
        "Edge"
    } else if ua.contains("Chrome") || ua.contains("CriOS") {
        "Chrome"
    } else if ua.contains("Firefox") {
        "Firefox"
    } else if ua.contains("Safari") {
        "Safari"
    } else {
        "Browser"
    };
    let os = if ua.contains("Mac OS") {
        "macOS"
    } else if ua.contains("Windows") {
        "Windows"
    } else if ua.contains("Android") {
        "Android"
    } else if ua.contains("iPhone") || ua.contains("iPad") {
        "iOS"
    } else if ua.contains("Linux") || ua.contains("X11") {
        "Linux"
    } else {
        "device"
    };
    format!("{browser} on {os}")
}

impl Default for DashboardState {
    fn default() -> Self {
        Self::new()
    }
}

impl DashboardState {
    #[must_use]
    pub fn new() -> Self {
        Self {
            is_connected: RwSignal::new(false),
            reconnect_count: RwSignal::new(0),
            gateway_url: RwSignal::new(derive_gateway_url()),
            connection_error: RwSignal::new(None),
            is_reconnecting: RwSignal::new(false),
            has_connected_once: RwSignal::new(false),
            connection_epoch: RwSignal::new(0),
            recovery_subscriptions_epoch: RwSignal::new(None),
            #[cfg(feature = "panel-modular")]
            panel_discovery: RwSignal::new(PanelDiscoveryState::new()),
            #[cfg(feature = "panel-modular")]
            terminal_mutations: StoredValue::new(Mutex::new(None)),
            rpc_tx: StoredValue::new(None),
            next_id: StoredValue::new(Arc::new(Mutex::new(1))),
            event_handlers: StoredValue::new(Arc::new(Mutex::new(Vec::new()))),
            subscribed_topics: StoredValue::new(Arc::new(Mutex::new(BTreeSet::new()))),
            chat_stream_epoch: StoredValue::new(None),
            pty_topic_coverage: StoredValue::new(Arc::new(Mutex::new(HashMap::new()))),
            disconnect_tx: StoredValue::new(None),
            alerts: RwSignal::new(HashMap::new()),
            alert_subscription_id: StoredValue::new(None),
            pending_approvals: RwSignal::new(Vec::new()),
            pending_telecom_approvals: RwSignal::new(Vec::new()),
            telecom_refresh_in_flight: StoredValue::new(Arc::new(AtomicBool::new(false))),
            approval_subscription_id: StoredValue::new(None),
            clarifications: RwSignal::new(ClarificationBoard::default()),
            needs_token: RwSignal::new(false),
            token_was_rejected: RwSignal::new(false),
            connection_failure: RwSignal::new(None),
            protected_user: RwSignal::new(None),
            native_auth: StoredValue::new(Arc::new(NativeAuthState::default())),
        }
        .with_native_cleanup()
    }

    /// Owner cleanup invalidates every outstanding native attempt so a late
    /// reply can never write a credential or set `protected_user` after the
    /// owner is gone.
    fn with_native_cleanup(self) -> Self {
        let auth = self.native_auth.get_value();
        on_cleanup(move || auth.invalidate());
        self
    }

    /// Capture the `needs_token` verdict from a `connect` response. A missing
    /// field resets to the safe default (not walled), keeping the signal
    /// consistent across reconnects. The response also carries a `role`; it is
    /// deliberately ignored — see the note above the `needs_token` field for
    /// why the client keeps no copy of it.
    fn capture_connect_verdict(&self, resp: &Value) {
        self.needs_token.set(
            resp.get("needs_token")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false),
        );
    }

    /// Record a typed failure and derive its legacy string. Centralised so the
    /// two never drift.
    fn set_failure(&self, f: ConnectionFailure) {
        let legacy = match &f {
            ConnectionFailure::AuthRequired => "auth required".to_string(),
            ConnectionFailure::Unreachable { detail }
            | ConnectionFailure::Timeout { detail }
            | ConnectionFailure::Rejected { detail }
            | ConnectionFailure::Dropped { detail }
            | ConnectionFailure::Unknown { detail } => detail.clone(),
        };
        self.connection_failure.set(Some(f));
        self.connection_error.set(Some(legacy));
    }

    /// Open the native pairing prompt without persisting or redirecting a ticket.
    pub fn request_native_pairing(&self) {
        if !native_expected() {
            return;
        }
        let state = *self;
        spawn_local(async move {
            let _ = state.disconnect().await;
            let _ = state.needs_token.try_set(true);
            let _ = state.token_was_rejected.try_set(false);
            let _ = state
                .connection_failure
                .try_set(Some(ConnectionFailure::AuthRequired));
        });
    }

    /// Native mode accepts an in-memory pairing ticket; the browser compatibility
    /// path retains its existing ticket/device/shared-token login behavior.
    pub fn submit_token(&self, token: String) {
        let token = token.trim().to_string();
        if token.is_empty() {
            return;
        }
        if native_expected() {
            if !matches!(
                classify_credential(&token),
                SubmittedCredential::BootstrapTicket
            ) {
                let _ = self.token_was_rejected.try_set(true);
                return;
            }
            // Keep the pairing form mounted while the native connection is
            // replaced, including when the user starts pairing from Settings.
            let _ = self.needs_token.try_set(true);
            let _ = self.token_was_rejected.try_set(false);
            let state = *self;
            spawn_local(async move {
                let _ = state.disconnect().await;
                let Some(auth) = state.native_auth.try_get_value() else {
                    return;
                };
                auth.stash_ticket(token);
                let _ = state.connect().await;
            });
            return;
        }
        match classify_credential(&token) {
            // Hand a ticket to the `?bt=` path rather than persisting it: it is
            // single-use, and the exchange returns the device token that actually
            // deserves storage. Navigating is the reload.
            SubmittedCredential::BootstrapTicket => redirect_with_bootstrap_ticket(&token),
            SubmittedCredential::DeviceToken => {
                persist_device_token(&token);
                scrub_credentials_and_reload();
            }
            SubmittedCredential::SharedToken => {
                persist_legacy_token(&token);
                scrub_credentials_and_reload();
            }
        }
    }

    /// Subscribe to Gateway events
    /// Returns a subscription ID that can be used to unsubscribe
    pub fn subscribe_events<F>(&self, handler: F) -> usize
    where
        F: Fn(GatewayEvent) + Send + Sync + 'static,
    {
        let handlers = self.event_handlers.with_value(std::clone::Clone::clone);
        let mut handlers = handlers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Reuse a vacated slot before growing: a long-lived session mounts
        // and unmounts views constantly, and an append-only Vec of dead
        // closures is a slow leak (each tombstone still rode every dispatch).
        if let Some((id, slot)) = handlers
            .iter_mut()
            .enumerate()
            .find(|(_, slot)| slot.is_none())
        {
            *slot = Some(Arc::new(handler));
            id
        } else {
            let id = handlers.len();
            handlers.push(Some(Arc::new(handler)));
            id
        }
    }

    /// Unsubscribe from events
    pub fn unsubscribe_events(&self, id: usize) {
        let handlers = self.event_handlers.with_value(std::clone::Clone::clone);
        let mut handlers = handlers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(slot) = handlers.get_mut(id) {
            // Vacate the slot instead of removing to preserve indices
            // (ids held by other components must not shift).
            *slot = None;
        }
    }

    /// Update alert state
    pub fn update_alert(&self, key: String, alert: SystemAlert) {
        self.alerts.update(|map| {
            map.insert(key, alert);
        });
    }

    /// Get alert state
    #[must_use]
    pub fn get_alert(&self, key: &str) -> Option<SystemAlert> {
        self.alerts.with(|map| map.get(key).cloned())
    }

    /// Clear alert state
    pub fn clear_alert(&self, key: &str) {
        self.alerts.update(|map| {
            map.remove(key);
        });
    }

    /// Dispatch event to all subscribers
    pub(crate) fn dispatch_event(&self, event: GatewayEvent) {
        // Copy the (Arc) handlers out under the lock, then drop the guard
        // before invoking any of them. A handler that synchronously calls
        // subscribe_events / unsubscribe_events on the same `event_handlers`
        // Mutex would otherwise re-enter the lock on the same thread and
        // deadlock (Wasm is single-threaded — no `try_lock` escape hatch).
        // Bind the `&Arc<Mutex<...>>` to a let first so the `MutexGuard`
        // borrows from a named location rather than a chain temporary.
        let store = self.event_handlers.with_value(std::clone::Clone::clone);
        let handlers = {
            let guard = store
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.iter().flatten().cloned().collect::<Vec<_>>()
        };
        for handler in handlers {
            handler(event.clone());
        }
    }

    /// Subscribe to a specific event topic on the Gateway.
    ///
    /// The pattern is filed in `subscribed_topics` only **after** the RPC
    /// succeeded on the connection it was issued on: the ledger is what a
    /// reconnect replays, so it records what the server accepted, not what was
    /// asked for (see `subscribe_recorded`). A failed subscribe therefore
    /// returns `Err` and leaves no entry - the caller decides whether to retry.
    /// A subscribe whose reply lands after a reconnect is re-issued once on the
    /// new socket, because the replay (which only knows ledger entries) will
    /// not cover it. A duplicate server-side subscribe is idempotent.
    pub async fn subscribe_topic(&self, pattern: &str) -> Result<(), String> {
        self.subscribe_topic_except(pattern, &[]).await
    }

    /// [`Self::subscribe_topic`], minus the topics in `except` - for a surface
    /// that never renders them. Unsubscribe with the same `except`
    /// ([`Self::unsubscribe_topic_except`]): the carve-out names the
    /// subscription, so another surface's plain subscription to the same
    /// pattern is neither narrowed nor removed by this one.
    pub async fn subscribe_topic_except(
        &self,
        pattern: &str,
        except: &[&str],
    ) -> Result<(), String> {
        /// One re-issue after a reconnect raced the reply; more would just
        /// chase a flapping socket.
        const ATTEMPTS: u32 = 2;
        let except: Vec<String> = except.iter().map(|e| (*e).to_string()).collect();
        let ledger = self.subscribed_topics.with_value(std::clone::Clone::clone);
        let mut last = SubscribeError::Superseded;
        for _ in 0..ATTEMPTS {
            if let Err(message) = self.await_gateway_ready().await {
                last = SubscribeError::Rpc(RpcFailure::local(message));
                break;
            }
            // Captured after readiness and before the request goes out: this
            // is the connection the request will be sent on.
            let Some(epoch_then) = self.connection_epoch.try_get_untracked() else {
                break;
            };
            let result = if is_pty_topic(pattern) && except.is_empty() {
                self.subscribe_pty_recorded(pattern, self.pty_coverage_io())
                    .await
            } else {
                subscribe_recorded(
                    &ledger,
                    (pattern.to_string(), except.clone()),
                    epoch_then,
                    || self.current_connection_epoch(),
                    self.send_rpc("events.subscribe", topics_request(pattern, &except)),
                )
                .await
            };
            log_subscribe_diagnostic(pattern, &result);
            match result {
                Ok(()) => {
                    self.acknowledge_chat_stream(epoch_then, pattern);
                    return Ok(());
                }
                Err(SubscribeError::Superseded) => last = SubscribeError::Superseded,
                Err(e) => return Err(e.into_message()),
            }
        }
        Err(last.into_message())
    }

    pub(crate) async fn subscribe_topic_at_epoch(
        &self,
        epoch: u64,
        pattern: &str,
    ) -> Result<(), String> {
        let ledger = self.subscribed_topics.with_value(std::clone::Clone::clone);
        let result = subscribe_recorded(
            &ledger,
            (pattern.to_owned(), Vec::new()),
            epoch,
            || self.current_connection_epoch(),
            self.rpc_call_at_epoch_with_code(
                epoch,
                "events.subscribe",
                topics_request(pattern, &[]),
            ),
        )
        .await;
        log_subscribe_diagnostic(pattern, &result);
        result.map_err(SubscribeError::into_message)
    }

    pub(crate) fn recovery_subscriptions_ready(&self, epoch: u64) -> bool {
        self.is_connected.get()
            && self.connection_epoch.get() == epoch
            && self.recovery_subscriptions_epoch.get() == Some(epoch)
    }

    fn acknowledge_chat_stream(&self, epoch: u64, pattern: &str) {
        if pattern == CHAT_STREAM_TOPIC && self.current_connection_epoch() == Some(epoch) {
            self.chat_stream_epoch.set_value(Some(epoch));
        }
    }

    /// Fence the selected transcript handoff on its component's existing subscription.
    pub(crate) async fn await_chat_stream(&self, epoch: u64) -> bool {
        let mut waited = 0;
        while self.current_connection_epoch() == Some(epoch) {
            let Some(registered) = self.subscribed_topics.try_with_value(|ledger| {
                ledger
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .iter()
                    .any(|(topic, _)| topic == CHAT_STREAM_TOPIC)
            }) else {
                return false;
            };
            if !registered || self.chat_stream_epoch.try_get_value() == Some(Some(epoch)) {
                return true;
            }
            if waited >= GATEWAY_READY_TIMEOUT_MS {
                break;
            }
            TimeoutFuture::new(GATEWAY_READY_POLL_MS).await;
            waited += GATEWAY_READY_POLL_MS;
        }
        false
    }

    pub(crate) fn current_connection_epoch(&self) -> Option<u64> {
        self.is_connected
            .try_get_untracked()
            .unwrap_or(false)
            .then(|| self.connection_epoch.try_get_untracked())
            .flatten()
    }

    fn pty_coverage_io(&self) -> PtyCoverageIo {
        let state = *self;
        PtyCoverageIo {
            rpc: Arc::new(move |method, params| {
                async move {
                    // No readiness wait here: the effect gate already selected the
                    // current epoch, and send_rpc sends before its first await.
                    state
                        .send_rpc(method, params)
                        .await
                        .map_err(|error| error.message)
                }
                .boxed_local()
            }),
            schedule: Arc::new(|work| {
                spawn_local(async move {
                    if work.run().await.is_err() {
                        // Never expose an RPC payload or retain a disposed Owner.
                        #[cfg(target_arch = "wasm32")]
                        web_sys::console::warn_1(&"PTY topic release failed".into());
                    }
                })
            }),
        }
    }

    fn pty_coverage_slot(
        &self,
        topic: &str,
        io: PtyCoverageIo,
    ) -> Result<Arc<PtyTopicCoverage>, String> {
        let topic = match topic {
            "pty.screen" => "pty.screen",
            "pty.exit" => "pty.exit",
            _ => return Err("Unsupported PTY topic".into()),
        };
        let epoch = self.current_connection_epoch().ok_or("Not connected")?;
        let slots = self
            .pty_topic_coverage
            .try_get_value()
            .ok_or("Panel disposed")?;
        let ledger = self
            .subscribed_topics
            .try_get_value()
            .ok_or("Panel disposed")?;
        let mut slots = slots.lock().unwrap_or_else(|e| e.into_inner());
        let slot = slots.entry(topic).or_insert_with(|| {
            Arc::new(PtyTopicCoverage {
                state: *self,
                epoch,
                topic,
                owners: AtomicUsize::new(0),
                effect: futures::lock::Mutex::new(PtyCoverageStatus::Absent),
                ledger: ledger.clone(),
                io: io.clone(),
            })
        });
        if slot.epoch != epoch {
            *slot = Arc::new(PtyTopicCoverage {
                state: *self,
                epoch,
                topic,
                owners: AtomicUsize::new(0),
                effect: futures::lock::Mutex::new(PtyCoverageStatus::Absent),
                ledger,
                io,
            });
        }
        Ok(slot.clone())
    }

    /// Acquire an exact-topic lease for the currently connected PTY epoch.
    #[cfg(feature = "panel-modular")]
    pub(crate) async fn acquire_pty_topic(&self, topic: &str) -> Result<PtyTopicLease, String> {
        self.await_gateway_ready().await?;
        self.acquire_pty_topic_with_io(topic, self.pty_coverage_io())
            .await
    }

    /// Terminal-only acquisition must never migrate into a replacement connection.
    pub(crate) async fn acquire_pty_topic_at_epoch(
        &self,
        topic: &str,
        epoch: u64,
    ) -> Result<PtyTopicLease, String> {
        self.acquire_pty_topic_at_epoch_with_io(
            topic,
            epoch,
            self.pty_coverage_io(),
            self.await_gateway_ready(),
        )
        .await
    }

    pub(crate) async fn acquire_pty_topic_at_epoch_with_io(
        &self,
        topic: &str,
        epoch: u64,
        io: PtyCoverageIo,
        ready: impl std::future::Future<Output = Result<(), String>>,
    ) -> Result<PtyTopicLease, String> {
        self.check_pty_epoch(epoch)?;
        ready.await?;
        self.check_pty_epoch(epoch)?;
        self.acquire_pty_topic_with_io(topic, io).await
    }

    pub(crate) fn check_pty_epoch(&self, epoch: u64) -> Result<(), String> {
        if self.current_connection_epoch() != Some(epoch) {
            return Err("Terminal subscription epoch changed or disconnected".into());
        }
        Ok(())
    }

    pub(crate) async fn acquire_pty_topic_with_io(
        &self,
        topic: &str,
        io: PtyCoverageIo,
    ) -> Result<PtyTopicLease, String> {
        let coverage = self.pty_coverage_slot(topic, io)?;
        coverage.owners.fetch_add(1, Ordering::AcqRel);
        let (reply, result) = oneshot::channel();
        (coverage.io.schedule)(PtyCoverageWork::Acquire {
            lease: PtyTopicLease {
                coverage: coverage.clone(),
            },
            reply,
        });
        result
            .await
            .map_err(|_| "PTY coverage work stopped".to_string())?
    }

    async fn subscribe_pty_recorded(
        &self,
        topic: &str,
        io: PtyCoverageIo,
    ) -> Result<(), SubscribeError> {
        let coverage = self
            .pty_coverage_slot(topic, io)
            .map_err(|message| SubscribeError::Rpc(RpcFailure::local(message)))?;
        let mut status = coverage.effect.lock().await;
        if !coverage.is_current() {
            return Err(SubscribeError::Superseded);
        }
        *status = PtyCoverageStatus::Unconfirmed;
        let result = subscribe_recorded(
            &coverage.ledger,
            (topic.into(), Vec::new()),
            coverage.epoch,
            || self.current_connection_epoch(),
            async {
                (coverage.io.rpc)("events.subscribe", topics_request(topic, &[]))
                    .await
                    .map_err(RpcFailure::local)
            },
        )
        .await;
        if result.is_ok() {
            *status = PtyCoverageStatus::Confirmed;
        }
        result
    }

    async fn unsubscribe_pty_recorded(&self, topic: &str, io: PtyCoverageIo) -> Result<(), String> {
        let coverage = self.pty_coverage_slot(topic, io)?;
        let mut status = coverage.effect.lock().await;
        if !coverage.is_current() {
            return Err("PTY connection superseded".into());
        }
        if coverage.owners.load(Ordering::Acquire) == 0 {
            *status = PtyCoverageStatus::Absent;
            (coverage.io.rpc)("events.unsubscribe", topics_request(topic, &[])).await?;
            if !coverage.is_current() {
                return Err("PTY connection superseded".into());
            }
        }
        coverage
            .ledger
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&(topic.into(), Vec::new()));
        Ok(())
    }

    /// Subscribe **without** filing the pattern in the reconnect ledger.
    ///
    /// For component-scoped catch-all subscriptions (the home activity
    /// feed's `"**"`): the owning component re-subscribes from its own
    /// connect-driven effect on every reconnect, so a ledger entry would only
    /// outlive the component — turning every later reconnect of *this*
    /// socket into a receive-everything stream long after the view that
    /// wanted it is gone. The caller must pair this with
    /// [`Self::unsubscribe_topic`] on unmount.
    pub async fn subscribe_topic_ephemeral(&self, pattern: &str) -> Result<(), String> {
        self.rpc_call("events.subscribe", topics_request(pattern, &[]))
            .await
            .map(|_| ())
    }

    /// Unsubscribe from an event topic
    pub async fn unsubscribe_topic(&self, pattern: &str) -> Result<(), String> {
        self.unsubscribe_topic_except(pattern, &[]).await
    }

    /// Undo [`Self::subscribe_topic_except`] with the same `except`.
    pub async fn unsubscribe_topic_except(
        &self,
        pattern: &str,
        except: &[&str],
    ) -> Result<(), String> {
        if is_pty_topic(pattern) && except.is_empty() {
            self.await_gateway_ready().await?;
            return self
                .unsubscribe_pty_recorded(pattern, self.pty_coverage_io())
                .await;
        }
        let except: Vec<String> = except.iter().map(|e| (*e).to_string()).collect();
        self.rpc_call("events.unsubscribe", topics_request(pattern, &except))
            .await?;
        self.subscribed_topics.with_value(|set| {
            set.lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&(pattern.to_string(), except));
        });
        Ok(())
    }

    /// Every subscription this socket must (re-)subscribe to after a connect.
    fn topics_to_replay(&self) -> Vec<LedgerEntry> {
        let ledger = self.subscribed_topics.with_value(|set| {
            set.lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
        });
        replay_set(&ledger)
    }

    /// Make an RPC call to the gateway, waiting for the socket if it is still
    /// connecting.
    ///
    /// # Why this waits
    ///
    /// `Self::send_rpc` answers "the socket is not up yet" with
    /// `Err("Not connected")` — a value indistinguishable from a verdict about
    /// the call. Every mount-time load in the Panel inherited that confusion: a
    /// page opened by URL or reloaded (as opposed to navigated to inside the
    /// SPA) issues its first read while `connect()` is still in flight, gets a
    /// failure back, renders whatever it was initialized with, and **never
    /// retries**. It reproduced 100% of the time, which is why it read as
    /// "this page is broken" rather than as a race.
    ///
    /// Sixty-eight mount-reachable call sites had been answering that question
    /// independently, in five different idioms (a tracked `Effect`, a bare
    /// `spawn_local`, a 3×500 ms retry loop, a 50×100 ms poll, a pure
    /// `should_fetch` predicate). Twenty-eight answered it wrong — thirteen
    /// fired outside any reactive scope, fifteen from an `Effect` that never
    /// read `is_connected` — and every one of those files had passing tests.
    /// So the floor lives here instead: a caller that never heard of
    /// `is_connected` still cannot ask too early.
    ///
    /// # What it does not do
    ///
    /// It does not re-run anything after a reconnect — that is a different
    /// question ("ask again", not "do not ask too early") and it is answered
    /// per page, by an `Effect` that reads `is_connected` alongside whatever
    /// else that page reloads on. See `WorkspacesView` (tracks
    /// `include_archived`) and `galaxy::GalaxyView` (tracks "agent list still
    /// empty", because re-running its fetch would discard the user's
    /// selection).
    ///
    /// A generic `on_gateway_ready(state, load)` helper was considered and
    /// **withdrawn under R10**: every site that needs re-running needs it
    /// keyed on additional signals, so a helper that knows only about
    /// `is_connected` would be strictly less capable than the four-line
    /// `Effect` it replaced, and would have had no callers.
    ///
    /// # The `String` face is a projection
    ///
    /// The wire hands back a full JSON-RPC error object; this method keeps
    /// `message` alone, derived from [`RpcFailure`] at exactly this one site,
    /// so every existing `String`-error consumer (and the `admin_refusal`
    /// classifier behind them) receives byte-identical text. A caller that
    /// needs the error **code** uses [`Self::rpc_call_with_code`] — never a
    /// re-parse of the message text.
    pub async fn rpc_call(&self, method: &str, params: Value) -> Result<Value, String> {
        self.rpc_call_with_code(method, params)
            .await
            .map_err(|failure| failure.message)
    }

    /// [`Self::rpc_call`], keeping the JSON-RPC error code.
    ///
    /// Same readiness floor, same single send path — the only difference is
    /// that the `Err` arm carries what the server actually said instead of
    /// its `message` projection. Born for the canvas conflict classifier
    /// (`api/canvas.rs` branches on `REVISION_CONFLICT`); any future caller
    /// that needs to branch on a code belongs here too.
    pub async fn rpc_call_with_code(
        &self,
        method: &str,
        params: Value,
    ) -> Result<Value, RpcFailure> {
        if let Err(message) = self.await_gateway_ready().await {
            return Err(RpcFailure::local(message));
        }
        self.send_rpc(method, params).await
    }

    /// Send only on the connection the caller selected, without waiting for a replacement.
    pub(crate) async fn rpc_call_at_epoch(
        &self,
        epoch: u64,
        method: &str,
        params: Value,
    ) -> Result<Value, String> {
        self.rpc_call_at_epoch_with_code(epoch, method, params)
            .await
            .map_err(|failure| failure.message)
    }

    pub(crate) async fn rpc_call_at_epoch_with_code(
        &self,
        epoch: u64,
        method: &str,
        params: Value,
    ) -> Result<Value, RpcFailure> {
        if self.current_connection_epoch() != Some(epoch) {
            return Err(RpcFailure::local("Gateway connection changed"));
        }
        self.send_rpc(method, params).await
    }

    #[cfg(feature = "panel-modular")]
    pub fn select_panel_project(
        &self,
        project_id: Option<String>,
    ) -> impl std::future::Future<Output = Result<(), String>> + 'static {
        let state = *self;
        let epoch = self.connection_epoch.get_untracked();
        let request = self
            .panel_discovery
            .try_update(|state| state.invalidate_context());
        async move {
            let request =
                request.ok_or_else(|| "Panel discovery owner was disposed".to_string())?;
            let result = state.rpc_call(aleph_protocol::panel::PANEL_PROJECT_SELECT_METHOD,
            serde_json::json!({"project_id": project_id, "idempotency_key": format!("panel-project-{epoch}-{request}")})).await;
            if state
                .panel_discovery
                .try_get_untracked()
                .is_none_or(|state| {
                    state.connection_epoch() != epoch || state.request_generation() != request
                })
            {
                return Ok(());
            }
            match result {
                Ok(_) => state.refresh_panel_discovery().await,
                Err(message) => {
                    state.panel_discovery.update(|state| {
                        state.mark_error_for_request(epoch, request, message.clone())
                    });
                    Err(message)
                }
            }
        }
    }

    /// Reconcile the mounted extension with the same scoped snapshot used on admission.
    #[cfg(feature = "panel-modular")]
    pub fn watch_mounted_panel_discovery(&self) {
        let state = *self;
        let mounted = Arc::new(AtomicBool::new(true));
        let cleanup = mounted.clone();
        on_cleanup(move || cleanup.store(false, Ordering::Release));
        spawn_local(async move {
            loop {
                TimeoutFuture::new(2_000).await;
                if !mounted.load(Ordering::Acquire) {
                    break;
                }
                let Some((epoch, generation)) =
                    state.panel_discovery.try_with_untracked(|discovery| {
                        (discovery.connection_epoch(), discovery.request_generation())
                    })
                else {
                    break;
                };
                let result = state
                    .rpc_call_at_epoch(
                        epoch,
                        aleph_protocol::panel::PANEL_UI_CAPABILITY_SNAPSHOT_METHOD,
                        Value::Null,
                    )
                    .await;
                if !mounted.load(Ordering::Acquire) {
                    break;
                }
                let snapshot = result.and_then(|value| {
                    serde_json::from_value::<aleph_protocol::panel::PanelUiContextSnapshot>(value)
                        .map_err(|error| error.to_string())
                });
                state.panel_discovery.try_maybe_update(|discovery| {
                    if discovery.connection_epoch() != epoch
                        || discovery.request_generation() != generation
                    {
                        return (false, ());
                    }
                    match snapshot {
                        Ok(next) => {
                            let changed = discovery.snapshot().is_none_or(|current| {
                                current.declarations != next.snapshot.declarations
                            }) || discovery.project_context()
                                != &next.project_context;
                            let accepted = discovery
                                .accept_context_snapshot_for_request(epoch, generation, next);
                            (changed && accepted == SnapshotUpdate::Accepted, ())
                        }
                        Err(message) => {
                            discovery.mark_error_for_request(epoch, generation, message);
                            (true, ())
                        }
                    }
                });
            }
        });
    }

    /// Refresh the complete canonical Panel snapshot for the current connection.
    #[cfg(feature = "panel-modular")]
    pub async fn refresh_panel_discovery(&self) -> Result<(), String> {
        let Some(epoch) = self.connection_epoch.try_get_untracked() else {
            return Err("Panel discovery owner was disposed".to_string());
        };
        let Some(request_generation) = self
            .panel_discovery
            .try_update(|state| state.begin_connection(epoch))
            .flatten()
        else {
            return Err("Panel discovery request is no longer active".to_string());
        };
        let response = self
            .rpc_call(
                aleph_protocol::panel::PANEL_UI_CAPABILITY_SNAPSHOT_METHOD,
                Value::Null,
            )
            .await;
        match response {
            Ok(value) => {
                match serde_json::from_value::<aleph_protocol::panel::PanelUiContextSnapshot>(value)
                {
                    Ok(snapshot) => {
                        match self.panel_discovery.try_update(|state| {
                            state.accept_context_snapshot_for_request(
                                epoch,
                                request_generation,
                                snapshot,
                            )
                        }) {
                            Some(
                                SnapshotUpdate::Accepted
                                | SnapshotUpdate::StaleEpoch
                                | SnapshotUpdate::StaleRequest
                                | SnapshotUpdate::StaleRevision,
                            ) => Ok(()),
                            None => Err("Panel discovery owner was disposed".to_string()),
                        }
                    }
                    Err(error) => {
                        let message =
                            format!("Panel discovery payload could not be decoded: {error}");
                        self.panel_discovery.update(|state| {
                            state.mark_error_for_request(epoch, request_generation, message.clone())
                        });
                        Err(message)
                    }
                }
            }
            Err(message) => {
                self.panel_discovery.update(|state| {
                    state.mark_error_for_request(epoch, request_generation, message.clone())
                });
                Err(message)
            }
        }
    }

    /// Mark discovery disconnected whenever the owning socket is no longer usable.
    #[cfg(feature = "panel-modular")]
    fn mark_panel_discovery_disconnected(&self) {
        if let Some(epoch) = self.connection_epoch.try_get_untracked() {
            self.panel_discovery.update(|state| state.disconnect(epoch));
        }
    }

    #[cfg(not(feature = "panel-modular"))]
    fn mark_panel_discovery_disconnected(&self) {}

    /// Park until the socket is authorized, bounded by
    /// [`GATEWAY_READY_TIMEOUT_MS`].
    ///
    /// Returns immediately on the hot path — once connected this costs one
    /// untracked signal read and never yields, so a warm Panel is unaffected.
    async fn await_gateway_ready(&self) -> Result<(), String> {
        let mut waited = 0_u32;
        loop {
            // `try_get_untracked`, not `get_untracked`, because this loop reads
            // signals on the far side of an `.await` — see `crate::disposed_reads`,
            // whose rule admits no exceptions even for root-owned signals. Note
            // that guard's scanner only walks `spawn_local` blocks and cannot see
            // an `async fn` like this one, so this is the rule being followed,
            // not the rule being enforced.
            //
            // `None` means the whole `DashboardState` scope is gone (the page is
            // tearing down). Give up rather than park a task nothing can wake.
            let (Some(connected), Some(walled)) = (
                self.is_connected.try_get_untracked(),
                self.needs_token.try_get_untracked(),
            ) else {
                return Err(GATEWAY_NOT_READY.to_string());
            };
            match gateway_readiness(connected, walled) {
                GatewayReadiness::Ready => return Ok(()),
                GatewayReadiness::Walled => return Err(GATEWAY_NOT_READY.to_string()),
                GatewayReadiness::TooEarly if waited >= GATEWAY_READY_TIMEOUT_MS => {
                    return Err(GATEWAY_NOT_READY.to_string());
                }
                GatewayReadiness::TooEarly => {}
            }
            TimeoutFuture::new(GATEWAY_READY_POLL_MS).await;
            waited += GATEWAY_READY_POLL_MS;
        }
    }

    /// Put a request on the wire **without** waiting for authorization.
    ///
    /// Private, and it has exactly one legitimate caller: [`Self::handshake`],
    /// whose `connect` call is the thing that makes the socket authorized in
    /// the first place. Routing it through [`Self::rpc_call`] would deadlock —
    /// the handshake would wait for a state only the handshake can produce.
    ///
    /// That carve-out is a *separate function* rather than a `method ==
    /// "connect"` test on purpose: an exemption spelled as a string compare is
    /// one rename away from silently covering something else, and one new
    /// unauthorized method away from being wrong.
    async fn send_rpc(&self, method: &str, params: Value) -> Result<Value, RpcFailure> {
        // Generate unique ID
        let id = {
            let next_id = self.next_id.with_value(std::clone::Clone::clone);
            let mut id_gen = next_id
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let id = *id_gen;
            *id_gen += 1;
            id.to_string()
        };

        // Create oneshot channel for response
        let (response_tx, response_rx) = oneshot::channel();

        // Create RPC request
        let request = RpcRequest {
            id,
            method: method.to_string(),
            params,
            response_tx,
        };

        // Send request to message loop
        {
            let rpc_tx = self.rpc_tx.with_value(std::clone::Clone::clone);
            if let Some(tx) = rpc_tx {
                tx.unbounded_send(request).map_err(|e| {
                    // Keep the source error so triage can tell a closed channel
                    // from a full one (the old "Failed to send RPC request"
                    // string lumped every failure mode together).
                    RpcFailure::local(format!("Failed to send RPC request: {e}"))
                })?;
            } else {
                return Err(RpcFailure::local("Not connected"));
            }
        }

        // Wait for response, but don't hang forever. `onclose` covers the
        // socket-close case (it drops the pending sender → "Response channel
        // closed"); this 30s ceiling additionally covers a server that accepts
        // the request and then never replies without closing the socket,
        // converting an infinite spinner into a surfaced, retryable error.
        use futures::future::{select, Either};
        #[cfg(all(test, not(target_arch = "wasm32")))]
        let timeout = std::future::pending::<()>();
        #[cfg(not(all(test, not(target_arch = "wasm32"))))]
        let timeout = TimeoutFuture::new(30_000);
        match select(response_rx, timeout).await {
            Either::Left((res, _)) => {
                res.map_err(|e| RpcFailure::local(format!("Response channel closed: {e}")))?
            }
            Either::Right(((), _)) => Err(RpcFailure::local("Request timed out")),
        }
    }

    /// Host-only HTTP credential handoff. This never enters the public Tab SDK.
    #[cfg(all(target_arch = "wasm32", feature = "panel-modular"))]
    pub(crate) async fn panel_asset_credential(&self) -> Result<(String, String), ()> {
        let epoch = self.connection_epoch.try_get_untracked().ok_or(())?;
        let endpoint = self.gateway_url.try_get_untracked().ok_or(())?;
        let current = || {
            self.is_connected.try_get_untracked() == Some(true)
                && self.connection_epoch.try_get_untracked() == Some(epoch)
                && self.gateway_url.try_get_untracked().as_deref() == Some(endpoint.as_str())
        };
        if !current() {
            return Err(());
        }
        let token = if native_expected() {
            let lease = crate::api::native_credentials::load_lease(&NativeIpc)
                .await
                .map_err(|_| ())?;
            if self.protected_user.try_get_untracked().flatten().is_none()
                || !crate::api::native_credentials::endpoint_matches(&lease.gateway_url, &endpoint)
                || !crate::api::native_credentials::endpoint_allowed(&lease.gateway_url)
            {
                return Err(());
            }
            lease.credential.ok_or(())?.device_token
        } else {
            let credentials = read_connect_credentials();
            // Bootstrap is a one-time connect exchange, never an HTTP credential.
            credentials
                .device_token
                .or(credentials.legacy_token)
                .ok_or(())?
        };
        if !current() || token.is_empty() {
            return Err(());
        }
        Ok((endpoint, token))
    }

    /// Handshake outcome — distinguishes "authorized", "needs a token"
    /// (login wall, NOT a transport failure), and a transport-level failure.
    async fn handshake(&self, receipt: Option<AttemptReceipt>, dialed_url: &str) -> Handshake {
        // Native shell: the OS keyring is the only credential store. Decide
        // BEFORE `panel_device_identity` / `read_connect_credentials`, both of
        // which touch localStorage.
        if native_expected() {
            return self.native_handshake_branch(receipt, dialed_url).await;
        }
        let (device_id, device_name) = panel_device_identity();
        let creds = read_connect_credentials();
        let mut params = serde_json::json!({
            "device_id": device_id,
            "device_name": device_name,
        });

        // Priority: one-time bootstrap ticket > long-lived device token > legacy shared token.
        let credential_kind = if let Some(t) = creds.bootstrap_ticket.as_ref() {
            if let Some(map) = params.as_object_mut() {
                map.insert("bootstrap_ticket".to_string(), serde_json::json!(t));
            }
            "bootstrap"
        } else if let Some(t) = creds.device_token.as_ref() {
            if let Some(map) = params.as_object_mut() {
                map.insert("device_token".to_string(), serde_json::json!(t));
            }
            "device"
        } else if let Some(t) = creds.legacy_token.as_ref() {
            if let Some(map) = params.as_object_mut() {
                map.insert("token".to_string(), serde_json::json!(t));
            }
            "legacy"
        } else {
            "none"
        };

        // `send_rpc`, not `rpc_call`: this call is what makes the socket
        // authorized, so waiting for authorization here would deadlock.
        let response = self.send_rpc("connect", params).await;
        if !attempt_current(&receipt)
            || self.gateway_url.try_get_untracked().as_deref() != Some(dialed_url)
        {
            return Handshake::Superseded;
        }
        let resp = match response {
            Ok(r) => r,
            Err(e) => {
                return Handshake::Failed(classify(
                    FailureStage::Handshake,
                    Some(&e.message),
                    false,
                ));
            }
        };
        self.capture_connect_verdict(&resp);
        if resp.get("authorized").and_then(serde_json::Value::as_bool) == Some(true) {
            // A bootstrap exchange returns a fresh device token; store it for
            // subsequent reconnects and clear any legacy token.
            if let Some(dt) = resp.get("device_token").and_then(serde_json::Value::as_str) {
                persist_device_token(dt);
                clear_legacy_token();
            } else if credential_kind == "legacy" {
                if let Some(t) = creds.legacy_token {
                    persist_legacy_token(&t);
                }
            } else if credential_kind == "device" {
                // Device token still valid; keep it.
            }
            scrub_credentials_from_url();
            Handshake::Authorized
        } else {
            // Reachable but unauthorized: a stale/rotated/mismatched credential (if
            // any) must not silently re-fail next load. Login wall takes over.
            // Capture whether a credential was present *before* clearing it so
            // TokenWall can distinguish first-time vs rejected-token copy.
            let was_rejected = !read_connect_credentials().is_empty();
            clear_credentials();
            Handshake::NeedsToken { was_rejected }
        }
    }

    /// Native handshake via the Bridge keyring. Reuses the existing
    /// `connect` RPC on the already-open socket (`send_rpc`), so no second
    /// socket exists. Every state write after an await is fenced by the
    /// attempt receipt and uses `try_set`.
    async fn native_handshake_branch(
        &self,
        receipt: Option<AttemptReceipt>,
        dialed_url: &str,
    ) -> Handshake {
        let Some(receipt) = receipt else {
            // Attempt counter exhausted: fail closed.
            return Handshake::Failed(classify(
                FailureStage::Handshake,
                Some("Gateway connection failed"),
                false,
            ));
        };
        let state = *self;
        let auth = self.native_auth.get_value();
        // A pairing ticket from the URL goes to memory and leaves the URL; it
        // is never written to localStorage.
        if let Some(ticket) = ticket_from_search(&location_search()) {
            auth.stash_ticket(ticket);
            scrub_credentials_from_url();
        }
        let device_name = native_device_name();
        let dialed = dialed_url.to_string();
        let current = || {
            receipt.is_current()
                && state.gateway_url.try_get_untracked().as_deref() == Some(dialed.as_str())
        };
        let send_receipt = receipt.clone();
        let outcome = native_handshake(
            &NativeIpc,
            HandshakeRequest {
                dialed_url: &dialed,
                device_name: &device_name,
                auth: &auth,
                new_device_id: &new_device_id,
            },
            &current,
            move |params| async move {
                match state.send_rpc("connect", params).await {
                    Ok(resp) => {
                        if send_receipt.is_current() {
                            let walled = resp
                                .get("needs_token")
                                .and_then(serde_json::Value::as_bool)
                                .unwrap_or(false);
                            let _ = state.needs_token.try_set(walled);
                        }
                        Ok(resp)
                    }
                    // The transport message can echo the dialed URL: drop it.
                    Err(_) => Err(ConnectSendError),
                }
            },
        )
        .await;
        if !current() {
            return Handshake::Superseded;
        }
        match outcome {
            NativeOutcome::Protected { user_id } => {
                let _ = state.needs_token.try_set(false);
                let _ = state.token_was_rejected.try_set(false);
                let _ = state.protected_user.try_set(Some(user_id));
                Handshake::Authorized
            }
            // Works, but is NOT protected.
            NativeOutcome::Credentialless => {
                let _ = state.needs_token.try_set(false);
                let _ = state.token_was_rejected.try_set(false);
                Handshake::Authorized
            }
            NativeOutcome::NeedsToken { was_rejected } => {
                let _ = state.protected_user.try_set(None);
                Handshake::NeedsToken { was_rejected }
            }
            NativeOutcome::Superseded => Handshake::Superseded,
            NativeOutcome::Failed(f) => {
                let _ = state.protected_user.try_set(None);
                Handshake::Failed(classify(FailureStage::Handshake, Some(f.message()), false))
            }
        }
    }

    /// Connect to the gateway
    pub async fn connect(&self) -> Result<(), String> {
        let auth = self
            .native_auth
            .try_get_value()
            .ok_or("Connection owner closed")?;
        let receipt = auth.begin();
        if receipt.is_none() {
            let _ = self.disconnect().await;
            return Err("Connection attempts exhausted".to_string());
        }
        self.connect_attempt(receipt).await
    }

    /// Consume one message from the socket, returning the reason to end the receive loop.
    fn receive_socket_message(
        &self,
        receipt: &Option<AttemptReceipt>,
        url: &str,
        native: bool,
        msg: Option<Result<Value, ConnectionError>>,
        pending_rpcs: &mut PendingRpcs,
    ) -> Result<(), String> {
        if !socket_attempt_current(*self, receipt, url) {
            return Ok(());
        }
        let value = match msg {
            None => return Err("WebSocket stream ended".to_string()),
            Some(Ok(value)) => value,
            Some(Err(error)) => {
                let error = error.to_string();
                return Err(if !native {
                    format!("WebSocket dropped: {error}")
                } else if matches!(
                    classify(FailureStage::AfterOpen, Some(&error), false),
                    ConnectionFailure::AuthRequired
                ) {
                    "auth required".to_string()
                } else {
                    "Protected connection closed".to_string()
                });
            }
        };
        if let Some(id) = value.get("id").and_then(Value::as_str) {
            if let Some(tx) = pending_rpcs.remove(id) {
                if let Some(error) = value.get("error") {
                    let _ = tx.send(Err(parse_rpc_error(error)));
                } else if let Some(result) = value.get("result") {
                    let _ = tx.send(Ok(result.clone()));
                }
            }
        } else {
            if value.get("method").and_then(Value::as_str)
                == Some(aleph_protocol::jsonrpc::TOPIC_EVENT_METHOD)
                && value.pointer("/params/topic").and_then(Value::as_str)
                    == Some("connection.warning")
                && value.pointer("/params/data/reason").and_then(Value::as_str)
                    == Some("events_overflow")
                && self.current_connection_epoch().is_some()
            {
                return Err("events_overflow".to_string());
            }
            dispatch_received_notification(*self, receipt, url, &value);
        }
        Ok(())
    }

    /// Claim an unintended drop before scheduling the existing reconnect flow.
    fn begin_socket_reconnect(
        &self,
        receipt: &Option<AttemptReceipt>,
        url: &str,
        native: bool,
        reason: Option<&str>,
    ) -> Option<AttemptReceipt> {
        if !socket_attempt_current(*self, receipt, url) {
            return None;
        }
        let auth = self.native_auth.try_get_value()?;
        auth.invalidate();
        let _ = self.protected_user.try_set(None);
        // Set the typed auth failure only, so ordinary drops keep the reconnecting phase.
        if matches!(
            classify(FailureStage::AfterOpen, reason, false),
            ConnectionFailure::AuthRequired
        ) {
            self.connection_failure
                .set(Some(ConnectionFailure::AuthRequired));
            self.token_was_rejected.set(true);
            if !native {
                clear_credentials();
            }
        }
        self.is_connected.set(false);
        self.mark_panel_discovery_disconnected();
        self.rpc_tx.set_value(None);
        auth.begin()
    }

    /// Publish authorization and return the replay that belongs to this socket's epoch.
    fn authorize_socket<S, Sf>(
        &self,
        sleep: S,
    ) -> impl std::future::Future<Output = ()> + use<S, Sf>
    where
        S: Fn(std::time::Duration) -> Sf,
        Sf: std::future::Future<Output = ()>,
    {
        let reconnecting = self.has_connected_once.get_untracked();
        let epoch = self.connection_epoch.get_untracked() + 1;
        self.recovery_subscriptions_epoch.set(None);
        self.connection_epoch.set(epoch);
        self.is_connected.set(true);
        self.connection_error.set(None);
        self.connection_failure.set(None);
        self.reconnect_count.set(0);
        self.is_reconnecting.set(false);
        self.has_connected_once.set(true);
        let state = *self;
        async move {
            let required = state.acknowledge_recovery_subscriptions(epoch, &sleep);
            let optional = async {
                let entries = state
                    .topics_to_replay()
                    .into_iter()
                    .filter(|(topic, except)| {
                        !except.is_empty() || !BASE_TOPICS.contains(&topic.as_str())
                    })
                    .collect();
                let failed = replay_subscriptions(entries, |topic, params| async move {
                    let result = state
                        .rpc_call_at_epoch(epoch, "events.subscribe", params)
                        .await;
                    if result.is_ok() {
                        state.acknowledge_chat_stream(epoch, &topic);
                    }
                    result
                })
                .await;
                if state.current_connection_epoch() != Some(epoch) {
                    return;
                }
                for (topic, _message) in failed {
                    leptos::logging::warn!("events.subscribe {topic}: error (replay)");
                }
            };
            futures::join!(required, optional);
            // A drop can lose a one-shot ask or terminal frame without remounting.
            if reconnecting && state.current_connection_epoch() == Some(epoch) {
                let _ = crate::api::ClarificationApi::refresh_pending(&state).await;
            }
        }
    }

    async fn acknowledge_recovery_subscriptions<S, Sf>(&self, epoch: u64, sleep: S)
    where
        S: Fn(std::time::Duration) -> Sf,
        Sf: std::future::Future<Output = ()>,
    {
        let attempts = BASE_TOPICS.map(|topic| {
            let sleep = &sleep;
            async move {
                use crate::state::reattach::REATTACH_BACKOFF;
                for attempt in 0..=REATTACH_BACKOFF.len() {
                    if self.current_connection_epoch() != Some(epoch) {
                        return false;
                    }
                    let result = self
                        .rpc_call_at_epoch_with_code(
                            epoch,
                            "events.subscribe",
                            topics_request(topic, &[]),
                        )
                        .await;
                    if self.current_connection_epoch() != Some(epoch) {
                        return false;
                    }
                    let result = result.map(|_| ()).map_err(SubscribeError::Rpc);
                    log_subscribe_diagnostic(topic, &result);
                    if result.is_ok() {
                        return true;
                    }
                    if let Some(delay) = REATTACH_BACKOFF.get(attempt) {
                        sleep(*delay).await;
                    }
                }
                false
            }
        });
        let acknowledged = futures::future::join_all(attempts).await;
        if acknowledged.into_iter().all(|ok| ok) && self.current_connection_epoch() == Some(epoch) {
            self.recovery_subscriptions_epoch.set(Some(epoch));
        }
    }

    async fn connect_attempt(&self, receipt: Option<AttemptReceipt>) -> Result<(), String> {
        // Every attempt starts a fresh fence and forgets the previous User; a
        // plain browser simply never sets it again.
        if !attempt_current(&receipt) {
            return Ok(());
        }
        let native = native_expected();
        let _ = self.protected_user.try_set(None);
        let _ = self.is_connected.try_set(false);
        self.mark_panel_discovery_disconnected();
        let mut previous = None;
        let _ = self
            .disconnect_tx
            .try_update_value(|slot| previous = slot.take());
        if let Some(previous) = previous {
            let _ = previous.send(());
        }
        let _ = self.rpc_tx.try_set_value(None);
        let url = self.gateway_url.get();
        if url.is_empty() {
            // `derive_gateway_url()` refused to build a plaintext socket URL
            // for a remote (non-loopback) http origin and returned this
            // sentinel instead — never hand WasmConnector an empty address.
            let detail = "Insecure transport: open this Panel over https to reach a remote gateway"
                .to_string();
            self.is_connected.set(false);
            self.mark_panel_discovery_disconnected();
            self.set_failure(ConnectionFailure::Unreachable {
                detail: detail.clone(),
            });
            return Err(detail);
        }
        let mut connector = WasmConnector::new();

        use futures::future::{select, Either};
        let open_result = {
            let connect_fut = Box::pin(connector.connect(&url));
            let open = select(connect_fut, TimeoutFuture::new(WS_OPEN_TIMEOUT_MS)).await;
            match open {
                Either::Left((res, _)) => res,
                Either::Right(((), _)) => {
                    // TCP may be up but WS upgrade hung — fail closed instead of
                    // spinning the boot gate forever.
                    Err(ConnectionError::ConnectFailed(
                        "WebSocket open timed out".into(),
                    ))
                }
            }
        };
        if !attempt_current(&receipt)
            || self.gateway_url.try_get_untracked().as_deref() != Some(url.as_str())
        {
            let _ = connector.disconnect().await;
            return Ok(());
        }
        match open_result {
            Ok(()) => {
                // Get the message stream
                let stream = connector.receive();

                // Create channels
                let (rpc_tx, rpc_rx) = mpsc::unbounded::<RpcRequest>();
                let (disconnect_tx, disconnect_rx) = oneshot::channel::<()>();

                // Store channels
                self.rpc_tx.set_value(Some(rpc_tx));
                self.disconnect_tx.set_value(Some(disconnect_tx));

                // Clone state for message loop
                let state = *self;
                let loop_receipt = receipt.clone();
                let loop_url = url.clone();
                #[cfg(all(feature = "runtime-qa", target_arch = "wasm32"))]
                install_qa_ingress(state, loop_receipt.clone(), loop_url.clone());

                // Spawn message loop task that owns the connector
                spawn_local(async move {
                    web_sys::console::log_1(&"Message loop started".into());

                    let mut stream = stream.fuse();
                    let mut rpc_rx = rpc_rx.fuse();
                    let mut disconnect_rx = disconnect_rx.fuse();
                    let mut pending_rpcs: PendingRpcs = HashMap::new();
                    // Track whether the loop exited because of an explicit
                    // disconnect() call (no auto-reconnect) or an unintentional
                    // drop (auto-reconnect to drive ConnectionPhase::Reconnecting
                    // → ServiceBlockingGate). Captured drop_reason becomes the
                    // connection_error surfaced in the UI.
                    let mut intentional_close = false;
                    let mut drop_reason: Option<String> = None;

                    loop {
                        if !socket_attempt_current(state, &loop_receipt, &loop_url) {
                            break;
                        }
                        // Use futures::select! to handle multiple async operations
                        futures::select! {
                            // Handle incoming RPC requests
                            rpc_req = rpc_rx.select_next_some() => {
                                if !socket_attempt_current(state, &loop_receipt, &loop_url) { break; }
                                let credential_request = rpc_req.method == "connect";
                                // Build JSON-RPC request
                                let request = serde_json::json!({
                                    "jsonrpc": "2.0",
                                    "id": rpc_req.id.clone(),
                                    "method": rpc_req.method,
                                    "params": rpc_req.params
                                });

                                // Register the pending response, then send
                                // (see `send_tracked`).
                                send_tracked(
                                    &mut pending_rpcs,
                                    rpc_req.id,
                                    rpc_req.response_tx,
                                    |_| connector.send(request),
                                    |e| {
                                        let detail = if native || credential_request {
                                            "Gateway request could not be sent".to_string()
                                        } else { e.to_string() };
                                        web_sys::console::error_1(&detail.clone().into());
                                        RpcFailure::local(detail)
                                    },
                                ).await;
                            }

                            // Handle incoming WebSocket messages. `next()` preserves
                            // the stream-end signal; `select_next_some()` turns a clean
                            // remote close into a permanently pending/panicking branch,
                            // which leaves `is_connected` true and prevents reconnect.
                            msg = stream.next() => {
                                if let Err(reason) = state.receive_socket_message(
                                    &loop_receipt, &loop_url, native, msg, &mut pending_rpcs,
                                ) {
                                    drop_reason = Some(reason);
                                    break;
                                }
                            }

                            // Handle disconnect signal
                            _ = disconnect_rx => {
                                web_sys::console::log_1(&"Disconnect signal received".into());
                                let _ = connector.disconnect().await;
                                intentional_close = true;
                                break;
                            }

                            // If all channels are closed, exit (graceful close
                            // by remote, or sender side dropped). Treated as
                            // unintentional — auto-reconnect handles it below.
                            complete => {
                                drop_reason = Some(
                                    "WebSocket closed (channels exhausted)".to_string(),
                                );
                                break;
                            }
                        }
                    }

                    let _ = connector.disconnect().await;
                    web_sys::console::log_1(&"Message loop stopped".into());
                    if !intentional_close {
                        if let Some(retry_receipt) = state.begin_socket_reconnect(
                            &loop_receipt,
                            &loop_url,
                            native,
                            drop_reason.as_deref(),
                        ) {
                            if let Some(reason) = drop_reason.as_deref() {
                                web_sys::console::warn_1(
                                    &format!("WS dropped unintentionally; auto-reconnecting. reason={reason}").into(),
                                );
                            }
                            spawn_local(async move {
                                let _ =
                                    state.reconnect_attempt(Some(retry_receipt), loop_url).await;
                            });
                        }
                    }
                });

                // Complete the session handshake before marking as connected.
                let handshake_state = *self;
                let handshake = handshake_state.handshake(receipt.clone(), &url).await;
                if !attempt_current(&receipt) {
                    return Ok(());
                }
                if native
                    && matches!(
                        &handshake,
                        Handshake::NeedsToken { .. } | Handshake::Failed(_) | Handshake::Superseded
                    )
                {
                    let mut sender = None;
                    let _ = self
                        .disconnect_tx
                        .try_update_value(|slot| sender = slot.take());
                    if let Some(sender) = sender {
                        let _ = sender.send(());
                    }
                    let _ = self.rpc_tx.try_set_value(None);
                }
                match handshake {
                    Handshake::Superseded => Ok(()),
                    Handshake::Authorized => {
                        spawn_local(self.authorize_socket(gloo_timers::future::sleep));

                        #[cfg(feature = "panel-modular")]
                        {
                            let state_for_panel_discovery = *self;
                            spawn_local(async move {
                                let _ = state_for_panel_discovery.refresh_panel_discovery().await;
                            });
                        }
                        Ok(())
                    }
                    Handshake::NeedsToken { was_rejected } => {
                        // Reachable but walled — do NOT mark connected and do NOT
                        // spawn subscriptions (only `connect` is allowed unauthorized).
                        self.is_connected.set(false);
                        self.mark_panel_discovery_disconnected();
                        self.needs_token.set(true);
                        self.token_was_rejected.set(was_rejected);
                        self.set_failure(ConnectionFailure::AuthRequired);
                        // Returning Ok keeps the boot/reconnect path from treating
                        // the wall as a transport failure. `needs_token` makes
                        // BootCheckGate yield (see `boot_gate_visible`), so the
                        // login wall (TokenWall) owns the screen instead of the
                        // higher-z-index "cannot reach core" gate burying it.
                        Ok(())
                    }
                    Handshake::Failed(f) => {
                        self.is_connected.set(false);
                        self.mark_panel_discovery_disconnected();
                        let msg = match &f {
                            ConnectionFailure::Unreachable { detail }
                            | ConnectionFailure::Timeout { detail }
                            | ConnectionFailure::Rejected { detail }
                            | ConnectionFailure::Dropped { detail }
                            | ConnectionFailure::Unknown { detail } => detail.clone(),
                            ConnectionFailure::AuthRequired => "auth required".to_string(),
                        };
                        self.set_failure(f);
                        Err(msg)
                    }
                }
            }
            Err(e) => {
                self.is_connected.set(false);
                self.mark_panel_discovery_disconnected();
                // Keep the connector's verdict: a peer that answered and
                // refused is `Rejected` (config problem, server is up), a
                // silent socket is `BeforeOpen`/`Unreachable`. Hardcoding
                // BeforeOpen here is what made every 403 read as "timed out".
                //
                // The socket alone cannot tell a 403 from a dead port, so a
                // refusal is corroborated by an independent probe of the
                // origin before we dare tell the user their server is up.
                // Only pay for it on that branch — a timeout already proved
                // silence, and probing it would just add another wait.
                let origin = if matches!(e, ConnectionError::FailedBeforeOpen(_)) {
                    probe_origin_liveness().await
                } else {
                    OriginLiveness::Unknown
                };
                if !attempt_current(&receipt) {
                    return Ok(());
                }
                let stage = stage_for_connect_error(&e, origin);
                let detail = if native {
                    "Gateway connection failed".to_string()
                } else {
                    e.to_string()
                };
                self.set_failure(classify(stage, Some(&detail), false));
                Err(detail)
            }
        }
    }

    /// Disconnect from the gateway
    pub async fn disconnect(&self) -> Result<(), String> {
        // A queued native action may first run after its reactive owner is gone.
        let Some(auth) = self.native_auth.try_get_value() else {
            return Ok(());
        };
        // Cleanup alert subscriptions first
        self.cleanup_alert_subscriptions();

        // Invalidate every outstanding native attempt and forget the User.
        auth.invalidate();
        let _ = self.protected_user.try_set(None);

        // Send disconnect signal to message loop (take ownership)
        let mut tx_opt = None;
        self.disconnect_tx.update_value(|v| {
            tx_opt = v.take();
        });
        if let Some(tx) = tx_opt {
            let _ = tx.send(());
        }

        // Clear RPC channel
        self.rpc_tx.set_value(None);

        // Update state
        self.is_connected.set(false);
        self.mark_panel_discovery_disconnected();
        self.connection_error.set(None);
        self.is_reconnecting.set(false);
        Ok(())
    }

    /// Attempt to reconnect. Differentiated by failure type: an `AuthRequired`
    /// failure breaks out immediately to the login wall (retrying the same bad
    /// token is wasted); every other class uses exponential backoff with
    /// downward jitter, reusing the shared `ReconnectStrategy`.
    pub async fn reconnect(&self) -> Result<(), String> {
        let Some(auth) = self.native_auth.try_get_value() else {
            return Ok(());
        };
        let Some(scope) = self.gateway_url.try_get_untracked() else {
            return Ok(());
        };
        self.reconnect_attempt(auth.begin(), scope).await
    }

    async fn reconnect_attempt(
        &self,
        mut retry_receipt: Option<AttemptReceipt>,
        scope: String,
    ) -> Result<(), String> {
        if !attempt_current(&retry_receipt)
            || self.gateway_url.try_get_untracked().as_deref() != Some(scope.as_str())
        {
            return Ok(());
        }
        use crate::state::connection::MAX_RECONNECT_ATTEMPTS;
        use shared_ui_logic::connection::{ConnectionFailure, ReconnectStrategy};

        if matches!(
            self.connection_failure.get_untracked(),
            Some(ConnectionFailure::AuthRequired)
        ) {
            self.needs_token.set(true);
            self.is_reconnecting.set(false);
            return Ok(());
        }

        let Some(auth) = self.native_auth.try_get_value() else {
            return Ok(());
        };
        self.is_reconnecting.set(true);
        #[cfg(all(feature = "runtime-qa", target_arch = "wasm32"))]
        publish_qa_reconnecting(self.connection_epoch.get_untracked());
        let mut strategy = ReconnectStrategy::new(MAX_RECONNECT_ATTEMPTS, 1000);
        let mut attempt: u32 = 0;
        while let Some(delay) = {
            // ~±10% downward jitter; Math::random is wasm-only.
            #[cfg(target_arch = "wasm32")]
            let permille = (js_sys::Math::random() * 100.0) as u64;
            #[cfg(not(target_arch = "wasm32"))]
            let permille = 0u64;
            strategy.next_delay_jittered(permille)
        } {
            self.reconnect_count.set(attempt);
            TimeoutFuture::new(delay as u32).await;
            if !attempt_current(&retry_receipt)
                || self.gateway_url.try_get_untracked().as_deref() != Some(scope.as_str())
            {
                return Ok(());
            }
            retry_receipt = auth.begin();
            let result = self.connect_attempt(retry_receipt.clone()).await;
            if !attempt_current(&retry_receipt) {
                return Ok(());
            }
            match result {
                Ok(()) => {
                    // connect() returns Ok for both Authorized and NeedsToken;
                    // if it walled, stop here (TokenWall covers it).
                    self.is_reconnecting.set(false);
                    return Ok(());
                }
                Err(_) => {
                    attempt += 1;
                }
            }
        }

        // Budget exhausted — leave the classified failure in place (connect()
        // already set it) so the gate shows the right copy.
        self.reconnect_count.set(MAX_RECONNECT_ATTEMPTS);
        self.is_reconnecting.set(false);
        Err("Reconnection failed".to_string())
    }

    /// Setup alert subscriptions
    ///
    /// This method subscribes to alert-related events from the Gateway and
    /// updates the DashboardState.alerts `HashMap` when events arrive.
    /// It also fetches initial alert states on mount.
    pub async fn setup_alert_subscriptions(&self) -> Result<(), String> {
        // Load initial alert states
        let state_for_init = *self;
        spawn_local(async move {
            if let Err(e) = state_for_init.load_initial_alerts().await {
                web_sys::console::error_1(&format!("Failed to load initial alerts: {e}").into());
            }
        });

        // Setup event handler for alert events
        let state = *self;
        let subscription_id = self.subscribe_events(move |event: GatewayEvent| {
            web_sys::console::log_1(
                &format!("Alert event received: {} - {:?}", event.topic, event.data).into(),
            );

            // Parse alert data and update state
            if event.topic.starts_with("alerts.") {
                // Extract alert type from topic (e.g., "alerts.system.health" -> "system.health")
                let alert_key = event.topic.strip_prefix("alerts.").unwrap_or(&event.topic);

                // Parse alert data
                if let Some(severity) = event.data.get("severity").and_then(|s| s.as_str()) {
                    let level = match severity {
                        "info" => crate::components::sidebar::AlertLevel::Info,
                        "warning" => crate::components::sidebar::AlertLevel::Warning,
                        "error" | "critical" => crate::components::sidebar::AlertLevel::Critical,
                        _ => {
                            web_sys::console::warn_1(
                                &format!("Unknown alert severity: {severity}").into(),
                            );
                            crate::components::sidebar::AlertLevel::None
                        }
                    };

                    let count = event
                        .data
                        .get("count")
                        .and_then(serde_json::Value::as_u64)
                        .map(|c| c as u32);

                    let message = event
                        .data
                        .get("message")
                        .and_then(|m| m.as_str())
                        .map(std::string::ToString::to_string);

                    // Create SystemAlert with String key (no memory leak)
                    let alert = crate::components::sidebar::SystemAlert {
                        key: alert_key.to_string(),
                        level,
                        count,
                        message,
                    };

                    // Update alert state
                    state.update_alert(alert.key.clone(), alert);
                } else {
                    // If no severity, clear the alert
                    web_sys::console::warn_1(
                        &format!("Alert event missing severity field: {}", event.topic).into(),
                    );
                    state.clear_alert(alert_key);
                }
            }
        });

        // Store subscription ID for cleanup
        self.alert_subscription_id.set_value(Some(subscription_id));

        // Subscribe last: the handler above exists even when this fails (the
        // reconnect replay seeds `alerts.**` regardless), and a slow or failing
        // subscribe cannot keep it from being registered.
        self.subscribe_topic("alerts.**").await
    }

    /// Refetch pending telecom approvals. `Some(Ok(()))` means the operator-only
    /// method succeeded; `Some(Err)` carries a refusal/failure; `None` means a
    /// refresh was already in flight. Non-operators see an empty list, never a
    /// private error surface. A single gate keeps event/open/poll refreshes
    /// from racing and painting an older snapshot over a newer one.
    pub async fn refresh_telecom_approvals(&self) -> Option<Result<(), RpcFailure>> {
        let in_flight = self.telecom_refresh_in_flight.with_value(Clone::clone);
        if in_flight
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return None;
        }
        let _guard = TelecomRefreshGuard(in_flight);
        let result = TelecomApprovalApi::list_pending(self).await;
        match result {
            Ok(list) => {
                self.pending_telecom_approvals.set(list);
                Some(Ok(()))
            }
            Err(error) => {
                self.pending_telecom_approvals.set(Vec::new());
                Some(Err(error))
            }
        }
    }

    /// Install a view-scoped 4s poll. Continue after an authorized `pending`
    /// response; an initial failure or a role refusal stops this run.
    /// Reconnect starts a fresh run, while cleanup stops a disposed view.
    /// No telecom metadata is broadcast via the shared event stream.
    pub fn poll_telecom_approvals_while_mounted(&self) {
        let state = *self;
        let mounted = Arc::new(AtomicBool::new(true));
        let cleanup = mounted.clone();
        on_cleanup(move || cleanup.store(false, Ordering::Release));
        Effect::new(move |previous: Option<Arc<AtomicBool>>| {
            if let Some(previous) = previous {
                previous.store(false, Ordering::Release);
            }
            let connected = state.is_connected.get();
            state.connection_epoch.track();
            let current = Arc::new(AtomicBool::new(true));
            if connected {
                let current_run = current.clone();
                let mounted_run = mounted.clone();
                spawn_local(async move {
                    let mut authorized = false;
                    loop {
                        if !mounted_run.load(Ordering::Acquire)
                            || !current_run.load(Ordering::Acquire)
                            || state.is_connected.try_get_untracked() != Some(true)
                        {
                            break;
                        }
                        let outcome = state.refresh_telecom_approvals().await;
                        if !telecom_poll_continues(authorized, &outcome) {
                            break;
                        }
                        authorized |= matches!(outcome, Some(Ok(())));
                        // Sequential awaits and the shared gate prevent overlap.
                        TimeoutFuture::new(TELECOM_APPROVAL_POLL_MS).await;
                    }
                });
            }
            current
        });
    }

    /// Subscribe to `approval.**` events so the `NotificationCenter` can render
    /// inline operator approval cards. The `ApprovalRequested` event is sparse
    /// (ids only), so `exec.approvals.pending` is the source of truth: any
    /// approval event simply triggers a refetch.
    pub async fn setup_approval_subscriptions(&self) -> Result<(), String> {
        // The refetch counter lets the seed below notice that an event already
        // delivered a newer list.
        let refetches = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let handler_refetches = Arc::clone(&refetches);
        let state = *self;
        let subscription_id =
            self.subscribe_events(move |event: GatewayEvent| match event.topic.as_str() {
                // `approval.reminder` is deliberately absent: it announces
                // nothing new about the pending set, so refetching on it would
                // be one round trip per reminder for a list that cannot have
                // changed. Its audience is the desktop shell's OS banner.
                "approval.requested" | "approval.resolved" | "approval.expired" => {
                    handler_refetches.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    spawn_local(async move {
                        if let Ok(list) = ExecApprovalApi::list_pending(&state).await {
                            state.pending_approvals.set(list);
                        }
                        state.refresh_telecom_approvals().await;
                    });
                }
                _ => {}
            });

        self.approval_subscription_id
            .set_value(Some(subscription_id));

        // Seed with whatever is already pending at connect time — AFTER the
        // handler exists (an event during the fetch is no longer missed) and
        // off this path: the mount effect awaits this method before it would
        // otherwise move on, so a slow `exec.approvals.pending` (30 s ceiling)
        // must not hold anything behind it. One task per call, one bounded RPC,
        // applied only if still current.
        let epoch = self
            .connection_epoch
            .try_get_untracked()
            .unwrap_or(u64::MAX);
        let edits = refetches.load(std::sync::atomic::Ordering::SeqCst);
        let seed_state = *self;
        spawn_local(async move {
            if let Ok(list) = ExecApprovalApi::list_pending(&seed_state).await {
                let applies = approval_seed_applies(
                    epoch,
                    seed_state
                        .connection_epoch
                        .try_get_untracked()
                        .unwrap_or(u64::MAX),
                    edits,
                    refetches.load(std::sync::atomic::Ordering::SeqCst),
                );
                if applies {
                    let _ = seed_state.pending_approvals.try_set(list);
                }
            }
            seed_state.refresh_telecom_approvals().await;
        });

        // Subscribe last, same reason as `setup_alert_subscriptions`.
        self.subscribe_topic("approval.**").await
    }

    /// Load initial alert states from Gateway
    ///
    /// This method fetches the current alert states when the UI first connects,
    /// ensuring that existing alerts are displayed even if no new events arrive.
    ///
    /// # Implementation Note
    ///
    /// Currently uses direct `rpc_call()` methods instead of a shared alerts API.
    /// The old `AlertsApi` lived in a `shared_ui_logic` crate that no longer exists in this tree
    /// (the shared crates now live under `shared/`), and it used a different `RpcClient`
    /// implementation that is incompatible with the current architecture.
    ///
    /// **TODO**: Refactor to a shared alerts API once the shared crates are unified and the
    /// `RpcClient` implementations are aligned.
    async fn load_initial_alerts(&self) -> Result<(), String> {
        web_sys::console::log_1(&"Loading initial alert states...".into());

        // Fetch system health
        match self.rpc_call("health", serde_json::json!({})).await {
            Ok(result) => {
                if let Some(status) = result.get("status").and_then(|s| s.as_str()) {
                    let level = match status {
                        "healthy" => crate::components::sidebar::AlertLevel::None,
                        "degraded" => crate::components::sidebar::AlertLevel::Warning,
                        "unhealthy" => crate::components::sidebar::AlertLevel::Critical,
                        _ => crate::components::sidebar::AlertLevel::None,
                    };

                    if level != crate::components::sidebar::AlertLevel::None {
                        let message = result
                            .get("message")
                            .and_then(|m| m.as_str())
                            .map(std::string::ToString::to_string);

                        let alert = crate::components::sidebar::SystemAlert {
                            key: "system.health".to_string(),
                            level,
                            count: None,
                            message,
                        };

                        self.update_alert(alert.key.clone(), alert);
                        web_sys::console::log_1(
                            &format!("Loaded system.health alert: {level:?}").into(),
                        );
                    }
                }
            }
            Err(e) => {
                web_sys::console::warn_1(&format!("Failed to fetch system health: {e}").into());
            }
        }

        // Fetch memory status
        match self.rpc_call("memory.stats", serde_json::json!({})).await {
            Ok(result) => {
                if let Some(db_size) = result
                    .get("databaseSizeMb")
                    .and_then(serde_json::Value::as_f64)
                {
                    // Warn if database is larger than 100MB
                    if db_size > 100.0 {
                        let alert = crate::components::sidebar::SystemAlert {
                            key: "memory.status".to_string(),
                            level: crate::components::sidebar::AlertLevel::Warning,
                            count: None,
                            message: Some(format!("Database size: {db_size:.1} MB")),
                        };

                        self.update_alert(alert.key.clone(), alert);
                        web_sys::console::log_1(
                            &format!("Loaded memory.status alert: {db_size:.1} MB").into(),
                        );
                    }
                }
            }
            Err(e) => {
                web_sys::console::warn_1(&format!("Failed to fetch memory stats: {e}").into());
            }
        }

        web_sys::console::log_1(&"Initial alert states loaded".into());
        Ok(())
    }

    /// Cleanup alert subscriptions
    ///
    /// This method unsubscribes from alert events and clears the subscription ID.
    pub fn cleanup_alert_subscriptions(&self) {
        if let Some(subscription_id) = self.alert_subscription_id.get_value() {
            self.unsubscribe_events(subscription_id);
            self.alert_subscription_id.set_value(None);
            web_sys::console::log_1(&"Unsubscribed from alert events".into());
        }
    }
}

#[component]
#[must_use]
pub fn DashboardContext(children: Children) -> impl IntoView {
    let state = DashboardState::new();
    #[cfg(feature = "panel-tab-spike")]
    {
        state.has_connected_once.set(true);
        state.panel_discovery.update(|discovery| {
            discovery.begin_connection(1);
            let _ = discovery.accept_snapshot(
                1,
                shared_ui_logic::panel::source::community_fixture_snapshot(),
            );
        });
    }
    provide_context(state);

    view! {
        <ErrorBoundary
            fallback=|errors| view! {
                <div class="min-h-screen flex items-center justify-center bg-surface text-text-primary p-8">
                    <div class="max-w-md w-full bg-surface-raised border border-danger/20 rounded-2xl p-8">
                        <h2 class="text-2xl font-bold text-danger mb-4 flex items-center gap-2">
                            "System Error"
                        </h2>
                        <div class="space-y-4">
                            <For
                                each=move || errors.get()
                                key=|(id, _)| id.clone()
                                children=move |(_, error)| {
                                    let error_string = error.to_string();
                                    view! {
                                        <div class="bg-danger-subtle border border-danger/20 rounded-xl p-4 text-sm text-danger font-mono">
                                            {error_string}
                                        </div>
                                    }
                                }
                            />
                        </div>
                        <button
                            on:click=|_| {
                                #[cfg(target_arch = "wasm32")]
                                {
                                    if let Some(w) = web_sys::window() {
                                        let _ = w.location().reload();
                                    }
                                }
                            }
                            class="mt-8 w-full py-3 bg-surface-sunken hover:bg-surface-raised rounded-xl transition-colors font-semibold"
                        >
                            "Reload Dashboard"
                        </button>
                    </div>
                </div>
            }
        >
            {children()}
        </ErrorBoundary>
    }
}

#[cfg(test)]
mod native_lifecycle_tests {
    use super::*;

    #[test]
    fn a_delayed_retry_does_not_supersede_a_new_connection() {
        let owner = Owner::new();
        owner.with(|| {
            let state = DashboardState::new();
            let scope = state.gateway_url.get_untracked();
            let auth = state.native_auth.get_value();
            let retry = state.reconnect_attempt(auth.begin(), scope);
            let new_attempt = auth.begin().unwrap();
            state.protected_user.set(Some("new-user".into()));
            state.is_connected.set(true);
            futures::executor::block_on(retry).unwrap();
            assert!(new_attempt.is_current());
            assert!(state.is_connected.get_untracked());
            assert_eq!(
                state.protected_user.get_untracked().as_deref(),
                Some("new-user")
            );
        });
        owner.cleanup();
    }

    #[test]
    fn queued_disconnect_is_harmless_after_dashboard_disposal() {
        let owner = Owner::new();
        let state = owner.with(DashboardState::new);
        let pending = state.disconnect();
        owner.cleanup();
        futures::executor::block_on(pending).unwrap();
    }

    #[test]
    fn destroying_the_dashboard_invalidates_the_native_attempt() {
        let owner = Owner::new();
        let receipt = owner.with(|| {
            DashboardState::new()
                .native_auth
                .with_value(|auth| auth.begin().unwrap())
        });
        assert!(receipt.is_current());
        owner.cleanup();
        assert!(!receipt.is_current());
    }
}

#[cfg(test)]
pub(crate) mod tests {
    // `role_is_operator` was imported here until 2026-08-08 — by NOTHING, the
    // import line was its only mention. It went out with the client-side role
    // predicate on 2026-08-07 (see the `DashboardState` field comment above),
    // and because `cargo check` does not build `#[cfg(test)]`, this dangling
    // name took the panel's ENTIRE unit-test target down with it, silently, for
    // a day: every test in this crate stopped compiling, so none of them ran
    // and none of them could fail.
    use super::{
        approval_seed_applies,
        // `role_is_operator` was removed with the cached `role` field (see the
        // 2026-08-07 note above); nothing in this module used it and only the
        // test tree still named it, so `cargo check -p aleph-panel` stayed
        // green while `cargo test` could not build (判据清单 §10).
        classify_credential,
        gateway_readiness,
        query_with_bootstrap_ticket,
        replay_set,
        replay_subscriptions,
        send_tracked,
        strip_params,
        subscribe_diagnostic,
        subscribe_recorded,
        ws_url_for,
        GatewayReadiness,
        PendingRpcs,
        RpcFailure,
        SubmittedCredential,
        SubscribeError,
        BASE_TOPICS,
        GATEWAY_NOT_READY,
    };
    use leptos::prelude::{provide_context, GetUntracked, GetValue, Set, Update, WithUntracked};
    use std::collections::BTreeSet;

    const RECOVERY_URL: &str = "ws://127.0.0.1:18790/ws";
    const RECOVERY_SESSION: &str = "agent:main:main:recovery";

    fn recovery_rpc_fixture() -> (
        super::DashboardState,
        crate::views::chat::ChatState,
        crate::state::sessions::SessionMap,
        futures::channel::mpsc::UnboundedReceiver<super::RpcRequest>,
    ) {
        use leptos::prelude::SetValue;

        let dash = super::DashboardState::new();
        dash.connection_epoch.set(7);
        dash.is_connected.set(true);
        let chat = crate::views::chat::ChatState::new();
        chat.pending_reattach.set(true);
        let sessions = crate::state::sessions::SessionMap::new();
        let (tx, rx) = futures::channel::mpsc::unbounded();
        dash.rpc_tx.set_value(Some(tx));
        (dash, chat, sessions, rx)
    }

    #[test]
    fn reattach_recovers_selected_history_even_after_turn_finishes() {
        use futures::{pin_mut, poll};
        use serde_json::json;

        let owner = leptos::prelude::Owner::new();
        owner.with(|| futures::executor::block_on(async {
            let (dash, chat, sessions, mut rpc) = recovery_rpc_fixture();
            let conv = sessions.adopt_session(chat, "main", RECOVERY_SESSION, || "Chat".into());
            chat.session_key.set(Some(RECOVERY_SESSION.into()));
            sessions.bind_run("finished", conv, Some(RECOVERY_SESSION));
            chat.start_assistant_message("finished");
            let recovery = crate::state::reattach::reattach_after_connect(
                dash, chat, sessions, None, crate::i18n::Locale::en, 7,
            );
            pin_mut!(recovery);
            assert!(poll!(&mut recovery).is_pending());
            let snapshot = rpc.try_recv().unwrap();
            assert_eq!(snapshot.method, "gateway.metrics.run_concurrency");
            snapshot.response_tx.send(Ok(json!({"running_seq": 11, "running_sessions": []}))).unwrap();

            assert!(poll!(&mut recovery).is_pending());
            assert_eq!(sessions.route_lookup("finished"), None);
            assert!(chat.pending_reattach.try_get_untracked().unwrap(), "history has not applied yet");
            let history = rpc.try_recv().unwrap();
            assert_eq!(history.method, "chat.history");
            assert_eq!(history.params, json!({"session_key": RECOVERY_SESSION, "limit": chat.history_limit.get_untracked()}));
            history.response_tx.send(Ok(json!({"messages": [{
                "role": "assistant", "content": "finished while disconnected",
                "context_tokens": 10, "context_window": 100
            }]}))).unwrap();
            recovery.await;
            assert_eq!(chat.messages.try_get_untracked().unwrap()[0].content, "finished while disconnected");
            assert!(!chat.pending_reattach.try_get_untracked().unwrap());
        }));
        owner.cleanup();
    }

    #[test]
    fn stale_history_reply_cannot_complete_recovery() {
        use futures::{pin_mut, poll};
        use serde_json::json;

        for supersession in [
            "window",
            "selection",
            "selection ABA",
            "mode",
            "epoch",
            "failure",
        ] {
            let owner = leptos::prelude::Owner::new();
            owner.with(|| {
                futures::executor::block_on(async {
                    let (dash, chat, sessions, mut rpc) = recovery_rpc_fixture();
                    let conv =
                        sessions.adopt_session(chat, "main", RECOVERY_SESSION, || "Chat".into());
                    chat.session_key.set(Some(RECOVERY_SESSION.into()));
                    chat.push_user_message("current transcript");
                    let recovery = crate::state::reattach::reattach_after_connect(
                        dash,
                        chat,
                        sessions,
                        None,
                        crate::i18n::Locale::en,
                        7,
                    );
                    pin_mut!(recovery);
                    assert!(poll!(&mut recovery).is_pending());
                    rpc.try_recv()
                        .unwrap()
                        .response_tx
                        .send(Ok(json!({
                            "running_seq": 12, "running_sessions": [RECOVERY_SESSION]
                        })))
                        .unwrap();
                    assert!(poll!(&mut recovery).is_pending());
                    let history = rpc.try_recv().unwrap();
                    match supersession {
                        "window" => chat.history_limit.update(|limit| *limit += 100),
                        "selection" | "selection ABA" => {
                            const OTHER: &str = "agent:main:main:elsewhere";
                            sessions.adopt_session(chat, "main", OTHER, || "Elsewhere".into());
                            chat.session_key.set(Some(OTHER.into()));
                            chat.push_user_message("new selection transcript");
                            if supersession == "selection ABA" {
                                sessions.activate(chat, conv);
                            }
                        }
                        "mode" => chat.room_project_id.set(Some("room".into())),
                        "epoch" => dash.connection_epoch.set(8),
                        "failure" => {}
                        _ => unreachable!(),
                    }
                    let response = if supersession == "failure" {
                        Err(super::RpcFailure::local("fixture could not load history"))
                    } else {
                        Ok(json!({"active_run": "stale", "messages": [{
                            "role": "assistant", "content": "old reply", "context_tokens": 10
                        }]}))
                    };
                    history.response_tx.send(response).unwrap();
                    assert!(poll!(&mut recovery).is_ready(), "{supersession}");
                    assert!(rpc.try_recv().is_err(), "{supersession}");
                    let expected = if supersession == "selection" {
                        "new selection transcript"
                    } else {
                        "current transcript"
                    };
                    assert_eq!(
                        chat.messages.try_get_untracked().unwrap()[0].content,
                        expected,
                        "{supersession}"
                    );
                    assert_eq!(sessions.route_lookup("stale"), None, "{supersession}");
                    assert!(
                        chat.pending_reattach.try_get_untracked().unwrap(),
                        "{supersession}"
                    );
                })
            });
            owner.cleanup();
        }
    }

    #[test]
    fn reattach_merges_live_output_during_history_and_trace() {
        use crate::api::native_credentials::AttemptClock;
        use crate::state::{canvas::CanvasState, layout::WorkspaceState};
        use crate::views::chat::{events::subscribe_run_events, state::ChatPhase};
        use futures::{pin_mut, poll};
        use serde_json::json;
        use std::sync::Arc;

        for (interruption, supersession) in [
            (None, None),
            (Some("history"), None),
            (Some("trace"), None),
            (Some("history"), Some("selection")),
            (Some("trace"), Some("epoch")),
            (Some("history"), Some("second terminal")),
        ] {
            let owner = leptos::prelude::Owner::new();
            owner.with(|| {
                futures::executor::block_on(async {
                    let (dash, chat, sessions, mut rpc) = recovery_rpc_fixture();
                    dash.gateway_url.set(RECOVERY_URL.into());
                    let receipt =
                        Some(AttemptClock::begin(&Arc::new(AttemptClock::default())).unwrap());
                    let conv =
                        sessions.adopt_session(chat, "main", RECOVERY_SESSION, || "Chat".into());
                    chat.session_key.set(Some(RECOVERY_SESSION.into()));
                    chat.push_user_message("local question");
                    let workspace = WorkspaceState::new();
                    let _ = subscribe_run_events(
                        &dash,
                        sessions,
                        chat,
                        workspace,
                        CanvasState::new(),
                        || panic!("no live trace rendering in this fixture"),
                    );
                    let emit = |event: &str, mut params: serde_json::Value| {
                        if params.get("run_id").is_none() {
                            params["run_id"] = json!("live");
                        }
                        params["session_key"] = json!(RECOVERY_SESSION);
                        assert!(super::dispatch_received_notification(
                            dash,
                            &receipt,
                            RECOVERY_URL,
                            &json!({"method": format!("stream.{event}"), "params": params})
                        ));
                    };
                    emit("run_accepted", json!({}));
                    emit("response_chunk", json!({"delta": "prefix "}));
                    let recovery = crate::state::reattach::reattach_after_connect(
                        dash,
                        chat,
                        sessions,
                        Some(workspace),
                        crate::i18n::Locale::en,
                        7,
                    );
                    pin_mut!(recovery);
                    assert!(poll!(&mut recovery).is_pending());
                    rpc.try_recv()
                        .unwrap()
                        .response_tx
                        .send(Ok(json!({
                            "running_seq": 11, "running_sessions": [RECOVERY_SESSION]
                        })))
                        .unwrap();
                    assert!(poll!(&mut recovery).is_pending());
                    let history = rpc.try_recv().unwrap();
                    assert_eq!(history.method, "chat.history");
                    emit("response_chunk", json!({"delta": "history "}));
                    let finish = || {
                        emit(
                            "run_complete",
                            json!({"summary": {
                                "final_response": "new terminal response",
                                "context_tokens": 73, "context_window": 100
                            }}),
                        );
                        match supersession {
                            Some("selection") => {
                                const OTHER: &str = "agent:main:main:elsewhere";
                                sessions.adopt_session(chat, "main", OTHER, || "Elsewhere".into());
                                chat.session_key.set(Some(OTHER.into()));
                                chat.push_user_message("new selection transcript");
                            }
                            Some("epoch") => dash.connection_epoch.set(8),
                            _ => {}
                        }
                    };
                    if interruption == Some("history") {
                        finish();
                    }
                    history
                        .response_tx
                        .send(Ok(json!({
                            "active_run": "live",
                            "messages": [{"role": "assistant", "content": "previous durable answer",
                                          "run_id": "old", "context_tokens": 10}]
                        })))
                        .unwrap();
                    if interruption != Some("history") {
                        assert!(poll!(&mut recovery).is_pending());
                        let trace = rpc.try_recv().unwrap();
                        assert_eq!(trace.method, "trace.by_runs");
                        if interruption == Some("trace") {
                            finish();
                        } else {
                            emit("response_chunk", json!({"delta": "trace "}));
                            emit("reasoning", json!({"content": "current thoughts"}));
                            emit(
                                "context_gauge",
                                json!({"context_tokens": 42, "context_window": 100}),
                            );
                        }
                        trace.response_tx.send(Ok(json!({"runs": {}}))).unwrap();
                    }
                    if let Some(supersession @ ("selection" | "epoch")) = supersession {
                        assert!(poll!(&mut recovery).is_ready(), "{supersession}");
                        assert!(rpc.try_recv().is_err(), "{supersession}");
                        assert!(chat.pending_reattach.get_untracked());
                        let expected = if supersession == "selection" {
                            "new selection transcript"
                        } else {
                            "new terminal response"
                        };
                        assert!(chat.messages.with_untracked(|rows| {
                            rows.iter().any(|row| row.content == expected)
                        }));
                        return;
                    }
                    if interruption.is_some() {
                        assert!(poll!(&mut recovery).is_pending());
                        let retry = rpc.try_recv().unwrap();
                        assert_eq!(retry.method, "chat.history");
                        assert_eq!(
                            retry.params,
                            json!({
                                "session_key": RECOVERY_SESSION,
                                "limit": chat.history_limit.get_untracked(),
                            })
                        );
                        if supersession == Some("second terminal") {
                            emit("run_accepted", json!({"run_id": "next"}));
                            emit(
                                "run_complete",
                                json!({
                                    "run_id": "next",
                                    "summary": {"final_response": "second terminal response"},
                                }),
                            );
                            retry.response_tx.send(Ok(json!({"messages": []}))).unwrap();
                            assert!(poll!(&mut recovery).is_ready());
                            assert!(rpc.try_recv().is_err());
                            assert!(chat.pending_reattach.get_untracked());
                            assert_eq!(
                                chat.assistant_text_for_run("live"),
                                "new terminal response"
                            );
                            assert_eq!(
                                chat.assistant_text_for_run("next"),
                                "second terminal response"
                            );
                            return;
                        }
                        let mut rows = vec![json!({
                            "role": "assistant", "content": "previous durable answer",
                            "run_id": "old", "context_tokens": 10,
                        })];
                        if interruption == Some("trace") {
                            rows.push(json!({
                                "role": "assistant", "content": "older projection of current run",
                                "run_id": "live",
                            }));
                        }
                        retry
                            .response_tx
                            .send(Ok(json!({"active_run": "live", "messages": rows})))
                            .unwrap();
                        assert!(poll!(&mut recovery).is_pending());
                        let trace = rpc.try_recv().unwrap();
                        assert_eq!(trace.method, "trace.by_runs");
                        trace
                            .response_tx
                            .send(Ok(json!({"runs": {"old": [{}]}})))
                            .unwrap();
                    }
                    assert!(poll!(&mut recovery).is_ready());
                    assert!(rpc.try_recv().is_err());
                    assert!(!chat.pending_reattach.get_untracked());
                    assert!(chat.messages.with_untracked(|rows| {
                        rows.iter()
                            .any(|row| row.content == "previous durable answer")
                    }));
                    if interruption.is_some() {
                        assert_eq!(sessions.route_lookup("live"), None);
                        assert_eq!(chat.active_run_id.get_untracked(), None);
                        assert_eq!(chat.phase.get_untracked(), ChatPhase::Idle);
                        assert_eq!(chat.assistant_text_for_run("live"), "new terminal response");
                        assert!(chat.messages.with_untracked(|rows| {
                            rows.iter()
                                .all(|row| row.content != "older projection of current run")
                        }));
                        assert_eq!(
                            chat.context_usage.get_untracked(),
                            Some(crate::views::chat::state::ContextUsage::Current(
                                shared_ui_logic::transcript::project_occupancy(
                                    Some(73),
                                    Some(100),
                                    None
                                )
                            ))
                        );
                    } else {
                        assert_eq!(chat.assistant_text_for_run("live"), "prefix history trace ");
                        assert_eq!(chat.reasoning_text.get_untracked(), "current thoughts");
                        assert_eq!(
                            chat.context_usage.get_untracked(),
                            Some(crate::views::chat::state::ContextUsage::Current(
                                shared_ui_logic::transcript::project_occupancy(
                                    Some(42),
                                    Some(100),
                                    None
                                )
                            ))
                        );
                        assert_eq!(sessions.route_lookup("live"), Some(conv));
                        emit("response_chunk", json!({"delta": "suffix"}));
                        assert_eq!(
                            chat.assistant_text_for_run("live"),
                            "prefix history trace suffix"
                        );
                    }
                })
            });
            owner.cleanup();
        }
    }

    #[test]
    fn reattach_merges_terminal_reply_trace_and_attachments() {
        assert_terminal_reply_recovery("run_error", false, false, false, "more live text");
        assert_terminal_reply_recovery("run_error", true, false, false, "text continues live");
        assert_terminal_reply_recovery("run_complete", false, false, false, "");
        assert_terminal_reply_recovery("run_complete", true, false, false, "");
    }

    #[test]
    fn reattach_places_attachment_before_the_first_anchored_step_in_a_history_slice() {
        assert_terminal_reply_recovery("run_complete", false, true, true, "");
    }

    #[test]
    fn reattach_renders_failure_without_a_preview_after_a_recovered_think() {
        assert_terminal_reply_recovery("run_error", true, true, false, "");
    }

    #[test]
    fn reattach_renders_failure_with_a_preview_and_tools_after_a_recovered_think() {
        assert_terminal_reply_recovery("run_error", true, true, false, "new Think preview");
    }

    fn assert_terminal_reply_recovery(
        terminal: &str,
        durable_user: bool,
        earlier_source: bool,
        paged: bool,
        preview: &str,
    ) {
        use crate::api::native_credentials::AttemptClock;
        use crate::state::{canvas::CanvasState, layout::WorkspaceState};
        use crate::views::chat::{
            events::subscribe_run_events,
            state::{ChatPhase, PendingAttachment},
            ChatState,
        };
        use futures::{pin_mut, poll};
        use serde_json::json;
        use std::sync::Arc;

        const RUN: &str = "terminal-run";
        const OLD_ANSWER: &str = "previous durable answer";
        const PARTIAL: &str = "durable partial text";
        const FINAL: &str = "latest finished answer";
        let owner = leptos::prelude::Owner::new();
        owner.with(|| {
                futures::executor::block_on(async {
                    let failed = terminal == "run_error";
                    let (dash, chat, sessions, mut rpc) = recovery_rpc_fixture();
                    dash.gateway_url.set(RECOVERY_URL.into());
                    let receipt =
                        Some(AttemptClock::begin(&Arc::new(AttemptClock::default())).unwrap());
                    sessions.adopt_session(chat, "main", RECOVERY_SESSION, || "Chat".into());
                    chat.session_key.set(Some(RECOVERY_SESSION.into()));
                    let row = chat.push_user_message_with_attachments(
                        "same question",
                        &[PendingAttachment {
                            name: "local.txt".into(),
                            mime_type: "text/plain".into(),
                            data_base64: String::new(),
                            size: 0,
                        }],
                    );
                    chat.bind_attachment_row(&row, RUN);
                    let workspace = WorkspaceState::new();
                    let _ = subscribe_run_events(
                        &dash,
                        sessions,
                        chat,
                        workspace,
                        CanvasState::new(),
                        || panic!("no live trace rendering in this fixture"),
                    );
                    let emit = |event: &str, mut params: serde_json::Value| {
                        params["run_id"] = json!(RUN);
                        params["session_key"] = json!(RECOVERY_SESSION);
                        assert!(super::dispatch_received_notification(
                            dash,
                            &receipt,
                            RECOVERY_URL,
                            &json!({"method": format!("stream.{event}"), "params": params})
                        ));
                    };
                    emit("run_accepted", json!({}));
                    chat.update_tool(RUN, "shared", "write_file", "running", None);
                    let recovery = crate::state::reattach::reattach_after_connect(
                        dash,
                        chat,
                        sessions,
                        Some(workspace),
                        crate::i18n::Locale::en,
                        7,
                    );
                    pin_mut!(recovery);
                    assert!(poll!(&mut recovery).is_pending());
                    rpc.try_recv()
                        .unwrap()
                        .response_tx
                        .send(Ok(json!({
                            "running_seq": 11, "running_sessions": [RECOVERY_SESSION]
                        })))
                        .unwrap();
                    assert!(poll!(&mut recovery).is_pending());
                    let first = rpc.try_recv().unwrap();
                    assert_eq!(first.method, "chat.history");
                    if failed {
                        if earlier_source {
                            crate::views::chat::events::apply_trace_event(
                                chat, workspace, RUN,
                                &json!({"kind": "turn_started", "iteration": 2}),
                                crate::i18n::Locale::en,
                            );
                        }
                        if !preview.is_empty() {
                            emit("response_chunk", json!({"delta": preview}));
                        }
                        assert_eq!(chat.assistant_text_for_run(RUN), preview);
                        if earlier_source && !preview.is_empty() {
                            chat.update_tool(RUN, "tail-tool", "exec", "running", None);
                        }
                        emit(terminal, json!({"error": "provider disconnected"}));
                    } else {
                        emit(
                            terminal,
                            json!({"summary": {
                                "final_response": FINAL,
                                "tool_summaries": [{"tool_id": "shared", "tool_name": "write_file",
                                    "duration_ms": 7, "success": false}],
                                "errors": [{"tool_id": "shared", "error": "denied"}]
                            }}),
                        );
                    }
                    sessions.set_server_running(12, Default::default());
                    first.response_tx.send(Ok(json!({"messages": []}))).unwrap();

                    assert!(poll!(&mut recovery).is_pending());
                    let retry = rpc.try_recv().unwrap();
                    assert_eq!(retry.method, "chat.history");
                    let mut history = vec![
                        json!({"role": "user", "content": "same question"}),
                        json!({"role": "assistant", "content": OLD_ANSWER}),
                        json!({"role": "user", "content": "same question",
                               "run_id": "terminal-run-next"}),
                    ];
                    if durable_user {
                        history.push(json!({
                            "role": "user", "content": "persisted question", "run_id": RUN,
                        }));
                    }
                    if paged {
                        history.extend([
                            json!({"role": "assistant", "content": PARTIAL, "source_seq": 29}),
                            json!({"role": "user", "content": "peer steer", "source_seq": 30,
                                   "author_user_id": "peer"}),
                        ]);
                    } else if !earlier_source {
                        history.push(json!({
                            "role": "assistant", "content": "earlier durable step", "run_id": RUN,
                        }));
                    }
                    let mut last = json!({"role": "assistant", "content": PARTIAL, "run_id": RUN});
                    if paged {
                        last["content"] = json!(FINAL);
                        last["source_seq"] = json!(31);
                    } else if earlier_source {
                        last["source_seq"] = json!(29);
                    }
                    history.push(last);
                    let total = if paged { history.len() + 1 } else { history.len() };
                    retry
                        .response_tx
                        .send(Ok(json!({"messages": history, "total": total})))
                        .unwrap();
                    assert!(poll!(&mut recovery).is_pending());
                    let trace = rpc.try_recv().unwrap();
                    assert_eq!(trace.method, "trace.by_runs");
                    assert_eq!(trace.params["run_ids"], json!([RUN]));
                    let trace_result = json!({"Success": {"output": "trace output"}});
                    let step_text = if earlier_source {
                        json!({"kind": "text_emitted", "iteration": 1, "stream": "final",
                               "text": PARTIAL, "assistant_source_seq": 29})
                    } else {
                        json!({"kind": "text_emitted", "iteration": 1, "stream": "final",
                               "text": "trace-only step"})
                    };
                    let events = json!([
                        {"kind": "turn_started", "iteration": 1},
                        step_text,
                        {"kind": "tool_call_started", "call": {
                            "tool_id": "trace-only", "tool_name": "exec", "input": {"command": "pwd"},
                        }},
                        {"kind": "tool_call_completed", "call": {
                            "tool_id": "trace-only", "tool_name": "exec", "duration_ms": 3,
                        }, "result": trace_result},
                        {"kind": "tool_call_started", "call": {
                            "tool_id": "shared", "tool_name": "write_file",
                        }},
                        {"kind": "tool_call_completed", "call": {
                            "tool_id": "shared", "tool_name": "write_file", "duration_ms": 5,
                        }, "result": {"Success": {"output": "written"}}},
                        {"kind": "turn_started", "iteration": 2}
                    ]);
                    trace
                        .response_tx
                        .send(Ok(json!({"runs": {(RUN): events}})))
                        .unwrap();
                    assert!(poll!(&mut recovery).is_ready());
                    assert!(rpc.try_recv().is_err());
                    assert!(!chat.pending_reattach.get_untracked());
                    assert_eq!(sessions.route_lookup(RUN), None);
                    assert_eq!(chat.active_run_id.get_untracked(), None);
                    assert_eq!(
                        chat.phase.get_untracked(),
                        if failed { ChatPhase::Error } else { ChatPhase::Idle },
                    );

                    let rows = chat.messages.get_untracked();
                    assert_eq!(rows.len(), if earlier_source && !paged { 6 } else { 7 },
                        "{terminal}, durable user: {durable_user}, prior source: {earlier_source}");
                    assert_eq!(chat.history_has_more.get_untracked(), paged);
                    assert!(rows[0].attachments.is_empty());
                    assert_eq!(rows[1].content, OLD_ANSWER);
                    assert!(rows[2].attachments.is_empty());
                    assert_eq!(rows[3].id, ChatState::attachment_row_id(RUN));
                    assert_eq!(
                        rows[3].content,
                        if durable_user { "persisted question" } else { "same question" },
                    );
                    assert_eq!(rows[3].attachments.len(), 1);
                    assert_eq!(rows[3].attachments[0].name, "local.txt");
                    if paged {
                        assert_eq!(rows[5].content, "peer steer");
                        assert_eq!(rows[5].author_user_id.as_deref(), Some("peer"));
                    } else if !earlier_source {
                        assert_eq!(rows[4].content, "earlier durable step");
                    }
                    let step = &rows[if earlier_source { 4 } else { 5 }];
                    assert_eq!(step.iteration, Some(1));
                    assert_eq!(step.content, if earlier_source { PARTIAL } else { "trace-only step" });
                    assert_eq!(step.tool_calls.len(), 2);
                    assert_eq!(step.tool_calls[0].tool_id, "trace-only");
                    assert_eq!(step.tool_calls[0].status, "completed");
                    let shared = &step.tool_calls[1];
                    assert_eq!(shared.tool_id, "shared");
                    assert_eq!(shared.status, if failed { "completed" } else { "failed" });
                    assert_eq!(shared.duration_ms, Some(if failed { 5 } else { 7 }));
                    let answer = rows.last().unwrap();
                    assert_eq!(answer.id, "assistant-terminal-run");
                    assert_eq!(answer.iteration, Some(2));
                    assert_eq!(answer.content, match (failed, earlier_source, durable_user) {
                        (true, true, _) => preview,
                        (true, false, true) => "durable partial text continues live",
                        (true, false, false) => "durable partial text\n\nmore live text",
                        (false, _, _) => FINAL,
                    });
                    assert_eq!(
                        answer.error.as_deref(),
                        failed.then_some("provider disconnected"),
                    );
                    let failed_after_tools = failed && earlier_source && !preview.is_empty();
                    assert_eq!(answer.tool_calls.len(), usize::from(failed_after_tools));
                    if failed_after_tools {
                        assert_eq!(answer.tool_calls[0].tool_id, "tail-tool");
                    }
                    if failed {
                        use crate::views::chat::timeline::{build_rows, TimelineRow};
                        let timeline = build_rows(&rows, |_| 0, |_| String::new(), |_| String::new());
                        assert!(matches!(timeline.last(), Some(TimelineRow::Message {
                            id, role, has_plan_archive: false, tool_call_count, ..
                        }) if id == &answer.id && role == "assistant" && *tool_call_count == answer.tool_calls.len()),
                            "failed reply with preview {preview:?} and {} tools needs a message bubble: {timeline:?}",
                            answer.tool_calls.len());
                    }
                    assert_eq!(answer.is_final, !failed || !earlier_source);
                    assert!(!answer.is_streaming);
                    let trace_payload = workspace.get_tool_payload(RUN, "trace-only").unwrap();
                    assert_eq!(trace_payload.args, Some(json!({"command": "pwd"})));
                    assert_eq!(trace_payload.result, Some(trace_result));
                    let shared_payload = workspace.get_tool_payload(RUN, "shared").unwrap();
                    assert_eq!(shared_payload.result, Some(if failed {
                        json!({"Success": {"output": "written"}})
                    } else {
                        json!({"Error": {"error": "denied"}})
                    }));
                })
            });
        owner.cleanup();
    }

    // Reconnect through the terminal retry, then replay the trace returned by Core.
    fn recover_completed_trace(
        history: serde_json::Value,
        trace: &[serde_json::Value],
        live_trace: &[serde_json::Value],
    ) -> Vec<crate::views::chat::state::ChatMessage> {
        use crate::api::native_credentials::AttemptClock;
        use crate::state::{canvas::CanvasState, layout::WorkspaceState};
        use crate::views::chat::events::{apply_trace_event, subscribe_run_events};
        use futures::{pin_mut, poll};
        use serde_json::json;
        use std::sync::Arc;

        let owner = leptos::prelude::Owner::new();
        let messages = owner.with(|| {
            futures::executor::block_on(async {
                let (dash, chat, sessions, mut rpc) = recovery_rpc_fixture();
                dash.gateway_url.set(RECOVERY_URL.into());
                let receipt =
                    Some(AttemptClock::begin(&Arc::new(AttemptClock::default())).unwrap());
                sessions.adopt_session(chat, "main", RECOVERY_SESSION, || "Chat".into());
                chat.session_key.set(Some(RECOVERY_SESSION.into()));
                let workspace = WorkspaceState::new();
                let locale = crate::i18n::Locale::en;
                let _ = subscribe_run_events(
                    &dash,
                    sessions,
                    chat,
                    workspace,
                    CanvasState::new(),
                    || panic!("trace projection is driven directly in this fixture"),
                );
                let emit = |event: &str, mut params: serde_json::Value| {
                    params["run_id"] = json!("live");
                    params["session_key"] = json!(RECOVERY_SESSION);
                    assert!(super::dispatch_received_notification(
                        dash,
                        &receipt,
                        RECOVERY_URL,
                        &json!({"method": format!("stream.{event}"), "params": params})
                    ));
                };
                emit("run_accepted", json!({}));
                let recovery = crate::state::reattach::reattach_after_connect(
                    dash,
                    chat,
                    sessions,
                    Some(workspace),
                    locale,
                    7,
                );
                pin_mut!(recovery);
                assert!(poll!(&mut recovery).is_pending());
                rpc.try_recv()
                    .unwrap()
                    .response_tx
                    .send(Ok(json!({
                        "running_seq": 11, "running_sessions": [RECOVERY_SESSION]
                    })))
                    .unwrap();
                assert!(poll!(&mut recovery).is_pending());
                let first = rpc.try_recv().unwrap();
                assert_eq!(first.method, "chat.history");
                for event in live_trace {
                    apply_trace_event(chat, workspace, "live", event, locale);
                }
                emit(
                    "run_complete",
                    json!({"summary": {"final_response": "final"}}),
                );
                sessions.set_server_running(12, Default::default());
                first.response_tx.send(Ok(json!({"messages": []}))).unwrap();
                assert!(poll!(&mut recovery).is_pending());
                let retry = rpc.try_recv().unwrap();
                assert_eq!(retry.method, "chat.history");
                retry
                    .response_tx
                    .send(Ok(json!({"messages": history})))
                    .unwrap();
                assert!(poll!(&mut recovery).is_pending());
                let replay = rpc.try_recv().unwrap();
                assert_eq!(replay.method, "trace.by_runs");
                assert_eq!(replay.params["run_ids"], json!(["live"]));
                replay
                    .response_tx
                    .send(Ok(json!({"runs": {"live": trace}})))
                    .unwrap();
                assert!(poll!(&mut recovery).is_ready());
                assert!(rpc.try_recv().is_err());
                chat.messages.get_untracked()
            })
        });
        owner.cleanup();
        messages
    }

    #[test]
    fn reattach_replaces_only_durable_thinks_rendered_by_their_trace() {
        use serde_json::json;

        let rows = recover_completed_trace(
            json!([
                {"role": "assistant", "content": "repeated", "source_seq": 3},
                {"role": "user", "content": "prompt", "run_id": "live"},
                {"role": "assistant", "content": "repeated", "source_seq": 20},
                {"role": "user", "content": "steer", "source_seq": 21, "author_user_id": "peer"},
                {"role": "assistant", "content": "repeated", "source_seq": 24},
                {"role": "assistant", "content": "overwritten trace text", "source_seq": 26},
                {"role": "assistant", "content": "legacy"},
                {"role": "assistant", "content": "final", "source_seq": 29, "run_id": "live"}
            ]),
            &[
                json!({"kind": "turn_started", "iteration": 1}),
                json!({"kind": "text_emitted", "iteration": 1, "stream": "final", "text": "trace only"}),
                json!({"kind": "turn_started", "iteration": 2}),
                json!({"kind": "text_emitted", "iteration": 2, "stream": "final",
                   "text": "repeated", "assistant_source_seq": 20}),
                json!({"kind": "tool_call_started", "iteration": 2,
                   "call": {"tool_id": "read-1", "tool_name": "read_file", "input": {}}}),
                json!({"kind": "tool_call_completed", "iteration": 2,
                   "call": {"tool_id": "read-1", "tool_name": "read_file", "duration_ms": 2},
                   "result": {"Success": {"output": "contents"}}}),
                json!({"kind": "turn_started", "iteration": 3}),
                json!({"kind": "text_emitted", "iteration": 3, "stream": "final",
                   "text": "repeated", "assistant_source_seq": 24}),
                json!({"kind": "turn_started", "iteration": 4}),
                json!({"kind": "text_emitted", "iteration": 4, "stream": "final",
                   "text": "overwritten trace text", "assistant_source_seq": 26}),
                json!({"kind": "text_emitted", "iteration": 4, "stream": "final", "text": "legacy"}),
                json!({"kind": "turn_started", "iteration": 5}),
                json!({"kind": "text_emitted", "iteration": 5, "stream": "final",
                   "text": "final", "assistant_source_seq": 29}),
            ],
            &[],
        );
        let visible: Vec<_> = rows
            .iter()
            .map(|row| (row.content.as_str(), row.iteration))
            .collect();
        assert_eq!(
            visible,
            [
                ("repeated", None),
                ("prompt", None),
                ("trace only", Some(1)),
                ("repeated", Some(2)),
                ("steer", None),
                ("repeated", Some(3)),
                ("overwritten trace text", None),
                ("legacy", None),
                ("legacy", Some(4)),
                ("final", Some(5)),
            ]
        );
        assert_eq!(rows[3].tool_calls[0].tool_id, "read-1");
        assert_eq!(rows[3].tool_calls[0].status, "completed");
        assert_eq!(rows[4].author_user_id.as_deref(), Some("peer"));
    }

    #[test]
    fn reattach_coalesces_only_archives_from_the_same_scratchpad_completion() {
        use serde_json::json;

        let scratchpad = |completion_seq: Option<u64>| {
            let mut call = json!({"tool_id": "sk-***REDACTED***", "tool_name": "scratchpad",
                                  "duration_ms": 1, "input": {"action": "set_plan"}});
            if let Some(seq) = completion_seq {
                call["scratchpad_completion_seq"] = json!(seq);
            }
            json!({"kind": "tool_call_completed", "iteration": 1, "call": call,
                "result": {"Success": {"output": json!({"success": true, "message": "ok",
                    "snapshot": {"complete": false, "objective": "same plan", "items": [
                        {"status": "in_progress", "text": "same item"}
                    ]}
                }).to_string()}}
            })
        };
        let live = [scratchpad(Some(1)), scratchpad(Some(2)), scratchpad(None)];
        let persisted = [
            scratchpad(Some(1)),
            scratchpad(Some(2)),
            scratchpad(Some(3)),
            scratchpad(None),
        ];
        let rows = recover_completed_trace(
            json!([
                {"role": "assistant", "content": "final", "run_id": "live"}
            ]),
            &persisted,
            &live,
        );
        let archives: Vec<_> = rows
            .iter()
            .filter(|row| row.plan_archive.is_some())
            .collect();
        // Completions 2 and 3 each retired a plan. Completion 2 appeared on both legs.
        // Each legacy observation has a plan to archive but no shared event identity.
        assert_eq!(archives.len(), 4);
        let archive_ids: std::collections::HashSet<_> =
            archives.iter().map(|row| row.id.as_str()).collect();
        assert_eq!(archive_ids.len(), 4);
        assert!(archive_ids.contains("plan-archive-scratchpad-4:live:2"));
        assert!(archive_ids.contains("plan-archive-scratchpad-4:live:3"));
        assert!(archives
            .iter()
            .all(|r| r.plan_archive == archives[0].plan_archive));
    }

    #[test]
    fn reattach_recovers_replaced_run_with_or_without_live_admission() {
        use crate::api::native_credentials::AttemptClock;
        use crate::state::{canvas::CanvasState, layout::WorkspaceState};
        use crate::views::chat::{
            events::subscribe_run_events, state::PendingAttachment, ChatState,
        };
        use futures::{pin_mut, poll};
        use serde_json::json;
        use std::sync::Arc;

        for (admission, queued_in_history, live_chunk) in [
            (None, false, false),
            (Some("replacement"), false, true),
            (Some("newer"), false, true),
            (Some("newer"), true, false),
            (Some("newer"), true, true),
        ] {
            let owner = leptos::prelude::Owner::new();
            owner.with(|| futures::executor::block_on(async {
                let (dash, chat, sessions, mut rpc) = recovery_rpc_fixture();
                dash.gateway_url.set(RECOVERY_URL.into());
                let receipt = Some(AttemptClock::begin(&Arc::new(AttemptClock::default())).unwrap());
                let conv = sessions.adopt_session(chat, "main", RECOVERY_SESSION, || "Chat".into());
                chat.session_key.set(Some(RECOVERY_SESSION.into()));
                let workspace = WorkspaceState::new();
                let _ = subscribe_run_events(&dash, sessions, chat, workspace, CanvasState::new(), || {
                    panic!("no live trace rendering in this fixture")
                });
                let emit = |event: &str, params| assert!(super::dispatch_received_notification(
                    dash, &receipt, RECOVERY_URL,
                    &json!({"method": format!("stream.{event}"), "params": params}),
                ));
                if queued_in_history {
                    let row = chat.push_user_message_with_attachments("question for newer run", &[PendingAttachment {
                        name: "queued.txt".into(), mime_type: "text/plain".into(), data_base64: String::new(), size: 0,
                    }]);
                    chat.bind_attachment_row(&row, "newer");
                }
                emit("run_accepted", json!({"run_id": "offline", "session_key": RECOVERY_SESSION}));
                if !queued_in_history {
                    emit("response_chunk", json!({"run_id": "offline", "delta": "before disconnect"}));
                }
                let recovery = crate::state::reattach::reattach_after_connect(
                    dash, chat, sessions, Some(workspace), crate::i18n::Locale::en, 7,
                );
                pin_mut!(recovery);
                assert!(poll!(&mut recovery).is_pending());
                rpc.try_recv().unwrap().response_tx.send(Ok(json!({
                    "running_seq": 11, "running_sessions": [RECOVERY_SESSION],
                }))).unwrap();
                assert!(poll!(&mut recovery).is_pending());
                let history = rpc.try_recv().unwrap();
                assert_eq!(history.method, "chat.history");
                emit("response_chunk", json!({"run_id": "replacement", "delta": "unrouted"}));
                let prior_text = if queued_in_history { "" } else { "before disconnect" };
                assert_eq!(chat.assistant_text_for_run("offline"), prior_text);
                assert_eq!(sessions.route_lookup("replacement"), None);
                if let Some(run_id) = admission {
                    emit("run_accepted", json!({"run_id": run_id, "session_key": RECOVERY_SESSION}));
                    if live_chunk {
                        emit("response_chunk", json!({"run_id": run_id, "delta": "live "}));
                    }
                }
                let pending = if queued_in_history {
                    json!([{"run_id": "newer", "ahead": 1}])
                } else {
                    json!([])
                };
                history.response_tx.send(Ok(json!({
                    "active_run": "replacement",
                    "pending": pending,
                    "messages": [{"role": "assistant", "content": "durable offline answer", "run_id": "offline"}],
                }))).unwrap();
                if poll!(&mut recovery).is_pending() {
                    let trace = rpc.try_recv().unwrap();
                    assert_eq!(trace.method, "trace.by_runs");
                    trace.response_tx.send(Ok(json!({"runs": {}}))).unwrap();
                    assert!(poll!(&mut recovery).is_ready());
                }
                let active = admission.unwrap_or("replacement");
                assert_eq!(sessions.route_lookup(active), Some(conv));
                assert_eq!(chat.active_run_id.get_untracked().as_deref(), Some(active));
                if admission == Some("newer") {
                    assert_eq!(sessions.route_lookup("replacement"), None);
                    if queued_in_history {
                        if !live_chunk {
                            assert_eq!(chat.phase.get_untracked(), crate::views::chat::state::ChatPhase::Thinking);
                        }
                        assert!(!chat.pending_reattach.get_untracked());
                        emit("response_chunk", json!({"run_id": "newer", "delta": "after history"}));
                        let rows = chat.messages.get_untracked();
                        let ids = rows.iter().map(|row| row.id.as_str()).collect::<Vec<_>>();
                        assert_eq!(ids, [
                            "offline", &ChatState::attachment_row_id("newer"), "assistant-newer",
                        ]);
                        assert_eq!(rows[1].role, "user");
                        assert_eq!(rows[1].content, "question for newer run");
                        assert_eq!(rows[1].attachments.len(), 1);
                        assert_eq!(rows[1].attachments[0].name, "queued.txt");
                        assert_eq!(rows[2].content, if live_chunk { "live after history" } else { "after history" });
                    } else {
                        assert_eq!(chat.assistant_text_for_run("newer"), "live ");
                    }
                } else {
                    assert_eq!(sessions.route_lookup("offline"), None);
                    assert!(!chat.pending_reattach.get_untracked());
                    assert!(chat.messages.with_untracked(|rows| rows.iter().any(|row| row.content == "durable offline answer")));
                    emit("response_chunk", json!({"run_id": "replacement", "delta": "after history"}));
                    let expected = if admission.is_some() { "live after history" } else { "after history" };
                    assert_eq!(chat.assistant_text_for_run("replacement"), expected);
                }
            }));
            owner.cleanup();
        }
    }

    #[test]
    fn reattach_merges_peer_source_sequences_across_history_and_trace() {
        use crate::api::native_credentials::AttemptClock;
        use crate::state::{
            canvas::CanvasState, layout::WorkspaceState, user_directory::UserDirectoryState,
        };
        use crate::views::chat::events::subscribe_run_events;
        use futures::{pin_mut, poll};
        use serde_json::json;
        use std::sync::Arc;

        let owner = leptos::prelude::Owner::new();
        owner.with(|| {
            futures::executor::block_on(async {
                let (dash, chat, sessions, mut rpc) = recovery_rpc_fixture();
                dash.gateway_url.set(RECOVERY_URL.into());
                let receipt =
                    Some(AttemptClock::begin(&Arc::new(AttemptClock::default())).unwrap());
                sessions.adopt_session(chat, "main", RECOVERY_SESSION, || "Chat".into());
                chat.session_key.set(Some(RECOVERY_SESSION.into()));
                let workspace = WorkspaceState::new();
                let directory = UserDirectoryState::new();
                directory.my_user_id.set(Some("viewer".into()));
                provide_context(directory);
                let _ = subscribe_run_events(
                    &dash,
                    sessions,
                    chat,
                    workspace,
                    CanvasState::new(),
                    || panic!("no live trace rendering in this fixture"),
                );
                let emit = |event: &str, params| {
                    assert!(super::dispatch_received_notification(
                        dash,
                        &receipt,
                        RECOVERY_URL,
                        &json!({"method": format!("stream.{event}"), "params": params}),
                    ))
                };
                let peer = |seq| {
                    emit(
                        "session_user_message",
                        json!({
                            "session_key": RECOVERY_SESSION, "seq": seq, "content": "same question",
                            "author_user_id": "member", "timestamp": "2026-11-30T12:00:00Z",
                        }),
                    )
                };
                emit(
                    "run_accepted",
                    json!({"session_key": RECOVERY_SESSION, "run_id": "live"}),
                );
                let recovery = crate::state::reattach::reattach_after_connect(
                    dash,
                    chat,
                    sessions,
                    Some(workspace),
                    crate::i18n::Locale::en,
                    7,
                );
                pin_mut!(recovery);
                assert!(poll!(&mut recovery).is_pending());
                rpc.try_recv()
                    .unwrap()
                    .response_tx
                    .send(Ok(json!({
                        "running_seq": 11, "running_sessions": [RECOVERY_SESSION],
                    })))
                    .unwrap();
                assert!(poll!(&mut recovery).is_pending());
                let history = rpc.try_recv().unwrap();
                assert_eq!(history.method, "chat.history");
                peer(10);
                peer(11);
                history
                    .response_tx
                    .send(Ok(json!({"active_run": "live", "messages": [
                        {"role": "assistant", "content": "previous answer", "run_id": "old"},
                        {"role": "user", "content": "same question", "author_user_id": "member",
                         "timestamp": "2026-11-30T12:00:00Z", "source_seq": 10},
                    ]})))
                    .unwrap();
                assert!(poll!(&mut recovery).is_pending());
                let trace = rpc.try_recv().unwrap();
                assert_eq!(trace.method, "trace.by_runs");
                emit(
                    "response_chunk",
                    json!({"run_id": "live", "delta": "live answer"}),
                );
                peer(12);
                trace.response_tx.send(Ok(json!({"runs": {}}))).unwrap();
                assert!(poll!(&mut recovery).is_ready());
                assert!(!chat.pending_reattach.get_untracked());
                peer(10);
                peer(11);
                peer(12);
                let users = chat.messages.with_untracked(|rows| {
                    rows.iter()
                        .filter(|row| row.role == "user")
                        .map(|row| row.id.clone())
                        .collect::<Vec<_>>()
                });
                assert_eq!(users, ["peer-10", "peer-11", "peer-12"]);
                assert_eq!(chat.assistant_text_for_run("live"), "live answer");
            })
        });
        owner.cleanup();
    }

    #[test]
    fn reattach_shows_only_distinct_or_terminal_interruption_notices() {
        use futures::{pin_mut, poll};
        use serde_json::json;

        for (active, previous, notice) in [
            (Some("live"), "live", false),
            (Some("live"), "earlier", true),
            (None, "live", true),
        ] {
            let owner = leptos::prelude::Owner::new();
            owner.with(|| futures::executor::block_on(async {
                let (dash, chat, sessions, mut rpc) = recovery_rpc_fixture();
                let conv = sessions.adopt_session(chat, "main", RECOVERY_SESSION, || "Chat".into());
                chat.session_key.set(Some(RECOVERY_SESSION.into()));
                if let Some(run) = active {
                    sessions.bind_run(run, conv, Some(RECOVERY_SESSION));
                    chat.start_assistant_message(run);
                }
                let recovery = crate::state::reattach::reattach_after_connect(
                    dash, chat, sessions, None, crate::i18n::Locale::en, 7,
                );
                pin_mut!(recovery);
                assert!(poll!(&mut recovery).is_pending());
                rpc.try_recv().unwrap().response_tx.send(Ok(json!({
                    "running_seq": 11, "running_sessions": active.map(|_| RECOVERY_SESSION).into_iter().collect::<Vec<_>>()
                }))).unwrap();
                assert!(poll!(&mut recovery).is_pending());
                rpc.try_recv().unwrap().response_tx.send(Ok(json!({
                    "active_run": active, "session": {"last_run": {"run_id": previous, "disposition": "interrupted"}},
                    "messages": [{"role": "assistant", "content": "history", "context_tokens": 10}]
                }))).unwrap();
                assert!(poll!(&mut recovery).is_ready());
                assert_eq!(chat.messages.get_untracked().iter().any(|row| row.id == "last-run-notice"), notice);
            }));
            owner.cleanup();
        }
    }

    #[test]
    fn reattach_completes_without_waiting_for_optional_context_estimate() {
        use futures::{pin_mut, poll};
        use serde_json::json;

        let owner = leptos::prelude::Owner::new();
        owner.with(|| {
            futures::executor::block_on(async {
                let (dash, chat, sessions, mut rpc) = recovery_rpc_fixture();
                sessions.adopt_session(chat, "main", RECOVERY_SESSION, || "Chat".into());
                chat.session_key.set(Some(RECOVERY_SESSION.into()));
                let recovery = crate::state::reattach::reattach_after_connect(
                    dash,
                    chat,
                    sessions,
                    None,
                    crate::i18n::Locale::en,
                    7,
                );
                pin_mut!(recovery);
                assert!(poll!(&mut recovery).is_pending());
                rpc.try_recv()
                    .unwrap()
                    .response_tx
                    .send(Ok(json!({
                        "running_seq": 11, "running_sessions": []
                    })))
                    .unwrap();
                assert!(poll!(&mut recovery).is_pending());
                rpc.try_recv()
                    .unwrap()
                    .response_tx
                    .send(Ok(json!({
                        "messages": [{"role": "user", "content": "restored question"}]
                    })))
                    .unwrap();
                assert!(poll!(&mut recovery).is_ready());
                assert!(!chat.pending_reattach.get_untracked());
                assert_eq!(
                    chat.messages.get_untracked()[0].content,
                    "restored question"
                );
            })
        });
        owner.cleanup();
    }

    #[test]
    fn reattach_preserves_attachment_labels_for_exact_active_and_queued_receipts() {
        use crate::views::chat::state::PendingAttachment;
        use futures::{pin_mut, poll};
        use serde_json::json;

        let owner = leptos::prelude::Owner::new();
        owner.with(|| futures::executor::block_on(async {
            let (dash, chat, sessions, mut rpc) = recovery_rpc_fixture();
            let conv = sessions.adopt_session(chat, "main", RECOVERY_SESSION, || "Chat".into());
            chat.session_key.set(Some(RECOVERY_SESSION.into()));
            for (run_id, label) in [("active", "active.txt"), ("queued", "queued.txt"), ("different", "unmatched.txt")] {
                let row = chat.push_user_message_with_attachments("same question", &[PendingAttachment {
                    name: label.into(), mime_type: "text/plain".into(), data_base64: String::new(), size: 0,
                }]);
                chat.bind_attachment_row(&row, run_id);
            }
            sessions.bind_run("active", conv, Some(RECOVERY_SESSION));
            chat.active_run_id.set(Some("active".into()));
            let recovery = crate::state::reattach::reattach_after_connect(
                dash, chat, sessions, None, crate::i18n::Locale::en, 7,
            );
            pin_mut!(recovery);
            assert!(poll!(&mut recovery).is_pending());
            rpc.try_recv().unwrap().response_tx.send(Ok(json!({
                "running_seq": 11, "running_sessions": [RECOVERY_SESSION]
            }))).unwrap();
            assert!(poll!(&mut recovery).is_pending());
            rpc.try_recv().unwrap().response_tx.send(Ok(json!({
                "active_run": "active", "pending": [{"run_id": "queued", "ahead": 1}],
                "messages": [
                    {"role": "user", "content": "same question"},
                    {"role": "user", "content": "same question", "run_id": "active", "author_user_id": "member"}
                ]
            }))).unwrap();
            assert!(poll!(&mut recovery).is_ready());
            assert!(!chat.pending_reattach.get_untracked());
            let rows = chat.messages.get_untracked();
            let users = rows.iter().filter(|row| row.role == "user").collect::<Vec<_>>();
            assert_eq!(users.len(), 3);
            assert!(users.iter().all(|row| row.content == "same question"));
            assert!(users[0].attachments.is_empty());
            assert_eq!(users[1].attachments[0].name, "active.txt");
            assert_eq!(users[1].author_user_id.as_deref(), Some("member"));
            assert_eq!(users[2].attachments[0].name, "queued.txt");
        }));
        owner.cleanup();
    }

    #[test]
    fn reattach_keeps_an_unpersisted_active_attachment_before_assistant_and_queue() {
        use crate::views::chat::{state::PendingAttachment, ChatState};
        use futures::{pin_mut, poll};
        use serde_json::json;

        let owner = leptos::prelude::Owner::new();
        owner.with(|| futures::executor::block_on(async {
            let (dash, chat, sessions, mut rpc) = recovery_rpc_fixture();
            let conv = sessions.adopt_session(chat, "main", RECOVERY_SESSION, || "Chat".into());
            chat.session_key.set(Some(RECOVERY_SESSION.into()));
            for run_id in ["active", "queued"] {
                let row = chat.push_user_message_with_attachments("same question", &[PendingAttachment {
                    name: format!("{run_id}.txt"), mime_type: "text/plain".into(), data_base64: String::new(), size: 0,
                }]);
                chat.bind_attachment_row(&row, run_id);
            }
            sessions.bind_run("active", conv, Some(RECOVERY_SESSION));
            chat.start_assistant_message("active");
            for persisted in [false, true] {
                let recovery = crate::state::reattach::reattach_after_connect(
                    dash, chat, sessions, None, crate::i18n::Locale::en, 7,
                );
                pin_mut!(recovery);
                assert!(poll!(&mut recovery).is_pending());
                rpc.try_recv().unwrap().response_tx.send(Ok(json!({
                    "running_seq": 11, "running_sessions": [RECOVERY_SESSION],
                }))).unwrap();
                assert!(poll!(&mut recovery).is_pending());
                let mut messages = vec![json!({"role": "user", "content": "same question"})];
                if persisted {
                    messages.push(json!({"role": "user", "content": "same question", "run_id": "active"}));
                }
                rpc.try_recv().unwrap().response_tx.send(Ok(json!({
                    "active_run": "active", "pending": [{"run_id": "queued", "ahead": 1}], "messages": messages,
                }))).unwrap();
                assert!(poll!(&mut recovery).is_ready());
                let rows = chat.messages.get_untracked();
                let ids = rows.iter().map(|row| row.id.as_str()).collect::<Vec<_>>();
                assert_eq!(ids, ["hist-0", &ChatState::attachment_row_id("active"),
                    "assistant-active", &ChatState::attachment_row_id("queued")]);
                assert_eq!(rows[1].attachments[0].name, "active.txt");
                assert_eq!(rows[3].attachments[0].name, "queued.txt");
            }
        }));
        owner.cleanup();
    }

    #[test]
    fn delayed_history_estimate_respects_selection_application_and_real_usage() {
        use crate::components::chat_sidebar::{update_history_estimate, HistorySelection};
        use crate::views::chat::state::ContextUsage;
        use futures::{pin_mut, poll};
        use serde_json::json;
        use shared_ui_logic::transcript::project_occupancy;

        for change in ["none", "usage", "apply", "window", "epoch"] {
            let owner = leptos::prelude::Owner::new();
            owner.with(|| {
                futures::executor::block_on(async {
                    let (dash, chat, sessions, mut rpc) = recovery_rpc_fixture();
                    sessions.adopt_session(chat, "main", RECOVERY_SESSION, || "Chat".into());
                    chat.session_key.set(Some(RECOVERY_SESSION.into()));
                    let selection = HistorySelection::capture(dash, chat, sessions, Some(7));
                    let estimate = update_history_estimate(dash, chat, sessions, selection);
                    pin_mut!(estimate);
                    assert!(poll!(&mut estimate).is_pending());
                    let request = rpc.try_recv().unwrap();
                    assert_eq!(request.method, "chat.context_estimate");
                    let real = ContextUsage::Current(project_occupancy(Some(81), Some(100), None));
                    match change {
                        "usage" => chat.context_usage.set(Some(real)),
                        "apply" => chat
                            .history_apply_revision
                            .update(|revision| *revision += 1),
                        "window" => chat.history_limit.update(|limit| *limit += 1),
                        "epoch" => dash.connection_epoch.set(8),
                        _ => {}
                    }
                    request
                        .response_tx
                        .send(Ok(json!({"used_tokens": 8, "window_tokens": 100})))
                        .unwrap();
                    assert!(poll!(&mut estimate).is_ready());
                    let expected = match change {
                        "none" => Some(ContextUsage::Estimate(project_occupancy(
                            Some(8),
                            Some(100),
                            None,
                        ))),
                        "usage" => Some(real),
                        _ => None,
                    };
                    assert_eq!(chat.context_usage.get_untracked(), expected);
                })
            });
            owner.cleanup();
        }
    }

    #[test]
    fn reattach_without_selection_only_requires_the_running_snapshot() {
        use futures::{pin_mut, poll};
        use serde_json::json;

        let owner = leptos::prelude::Owner::new();
        owner.with(|| {
            futures::executor::block_on(async {
                let (dash, chat, sessions, mut rpc) = recovery_rpc_fixture();
                let recovery = crate::state::reattach::reattach_after_connect(
                    dash,
                    chat,
                    sessions,
                    None,
                    crate::i18n::Locale::en,
                    7,
                );
                pin_mut!(recovery);
                assert!(poll!(&mut recovery).is_pending());
                let snapshot = rpc.try_recv().unwrap();
                assert_eq!(snapshot.method, "gateway.metrics.run_concurrency");
                snapshot
                    .response_tx
                    .send(Ok(json!({
                        "running_seq": 13, "running_sessions": [RECOVERY_SESSION]
                    })))
                    .unwrap();
                recovery.await;
                assert!(sessions.is_running_session_key(RECOVERY_SESSION));
                assert!(!chat.pending_reattach.try_get_untracked().unwrap());
                assert!(
                    rpc.try_recv().is_err(),
                    "no selection should not load history"
                );
            })
        });
        owner.cleanup();
    }

    #[test]
    fn reattach_follows_the_selected_queue_only_if_the_accepted_set_is_running() {
        use crate::views::chat::state::ChatPhase;
        use futures::{pin_mut, poll};
        use serde_json::json;

        for is_running in [false, true] {
            let owner = leptos::prelude::Owner::new();
            owner.with(|| {
                futures::executor::block_on(async {
                    let (dash, chat, sessions, mut rpc) = recovery_rpc_fixture();
                    let conv =
                        sessions.adopt_session(chat, "main", RECOVERY_SESSION, || "Chat".into());
                    chat.session_key.set(Some(RECOVERY_SESSION.into()));
                    sessions.bind_run("queued", conv, Some(RECOVERY_SESSION));
                    chat.active_run_id.set(Some("queued".into()));
                    chat.mark_queued("queued", 3);
                    let recovery = crate::state::reattach::reattach_after_connect(
                        dash,
                        chat,
                        sessions,
                        None,
                        crate::i18n::Locale::en,
                        7,
                    );
                    pin_mut!(recovery);
                    assert!(poll!(&mut recovery).is_pending());
                    let accepted = is_running.then(|| RECOVERY_SESSION.to_string());
                    sessions.set_server_running(14, accepted.into_iter().collect());
                    let outdated = if is_running {
                        vec![]
                    } else {
                        vec![RECOVERY_SESSION]
                    };
                    rpc.try_recv()
                        .unwrap()
                        .response_tx
                        .send(Ok(json!({
                            "running_seq": 13, "running_sessions": outdated
                        })))
                        .unwrap();
                    assert!(poll!(&mut recovery).is_pending());
                    let history = rpc.try_recv().unwrap();
                    assert_eq!(history.method, "chat.history");
                    history.response_tx.send(Ok(json!({
                    "active_run": "previous",
                    "pending": [{"run_id": "queued", "ahead": 1}],
                    "messages": [{"role": "assistant", "content": "history", "context_tokens": 10}]
                }))).unwrap();
                    recovery.await;
                    assert_eq!(
                        sessions.is_running_session_key(RECOVERY_SESSION),
                        is_running
                    );
                    assert_eq!(sessions.route_lookup("previous"), None);
                    assert_eq!(sessions.route_lookup("queued"), is_running.then_some(conv));
                    assert_eq!(
                        chat.phase.try_get_untracked().unwrap(),
                        if is_running {
                            ChatPhase::Queued { ahead: 1 }
                        } else {
                            ChatPhase::Idle
                        }
                    );
                    assert!(!chat.pending_reattach.try_get_untracked().unwrap());
                })
            });
            owner.cleanup();
        }
    }

    #[test]
    fn event_overflow_on_current_socket_enters_one_reconnect() {
        use serde_json::{json, Value};
        let owner = leptos::prelude::Owner::new();
        owner.with(|| {
            let state = super::DashboardState::new();
            state.gateway_url.set(RECOVERY_URL.to_owned());
            let receipt = state.native_auth.get_value().begin();
            let mut pending = PendingRpcs::new();
            let mut receive = |receipt, url, frame| {
                state.receive_socket_message(receipt, url, false, frame, &mut pending)
            };
            // Wire fixture from gateway/server/connection/forward.rs::overflow_warning_frame.
            let warning: Value = serde_json::from_str(
                r#"{
                    "jsonrpc":"2.0", "method":"event",
                    "params": {
                        "topic":"connection.warning",
                        "data":{"reason":"events_overflow","dropped":7,"total_overflow":10,"advice":"reconnect"}
                    }
                }"#,
            )
            .unwrap();
            assert!(receive(&receipt, RECOVERY_URL, Some(Ok(warning.clone()))).is_ok());
            drop(state.authorize_socket(|_| std::future::ready(())));
            let mut other = warning.clone();
            other["params"]["data"]["reason"] = json!("rate_limited");
            assert!(receive(&receipt, RECOVERY_URL, Some(Ok(other))).is_ok());
            assert!(receive(&receipt, "ws://previous/ws", Some(Ok(warning.clone()))).is_ok());

            let reason = receive(&receipt, RECOVERY_URL, Some(Ok(warning.clone()))).unwrap_err();
            assert_eq!(reason, "events_overflow");
            let retry = state.begin_socket_reconnect(&receipt, RECOVERY_URL, false, Some(&reason)).unwrap();
            assert!(retry.is_current());
            assert!(!state.is_connected.get_untracked());
            assert!(state.connection_failure.get_untracked().is_none());
            assert!(receive(&receipt, RECOVERY_URL, Some(Ok(warning))).is_ok());
            assert!(state.begin_socket_reconnect(&receipt, RECOVERY_URL, false, Some(&reason)).is_none());
            assert!(retry.is_current());

            for error in [None, Some(super::ConnectionError::ConnectionLost("token_rotated".into()))] {
                let auth_failure = error.is_some();
                let next = state.native_auth.get_value().begin();
                drop(state.authorize_socket(|_| std::future::ready(())));
                let reason = state.receive_socket_message(&next, RECOVERY_URL, false, error.map(Err), &mut pending).unwrap_err();
                assert!(state.begin_socket_reconnect(&next, RECOVERY_URL, false, Some(&reason)).is_some());
                assert_eq!(state.token_was_rejected.get_untracked(), auth_failure);
                assert_eq!(state.connection_failure.get_untracked().is_some(), auth_failure);
            }
            let receipt = state.native_auth.get_value().begin();
            drop(state.authorize_socket(|_| std::future::ready(())));
            futures::executor::block_on(state.disconnect()).unwrap();
            assert!(state.begin_socket_reconnect(&receipt, RECOVERY_URL, false, None).is_none());
        });
        owner.cleanup();
    }

    #[test]
    fn recovery_waits_for_current_epoch_required_subscription_acks() {
        use crate::state::sessions::SessionMap;
        use crate::views::chat::ChatState;
        use futures::{pin_mut, poll};
        use leptos::prelude::{provide_context, SetValue};
        use serde_json::json;
        use std::collections::BTreeMap;
        use std::sync::{Arc, Mutex};
        use std::task::Poll;

        let owner = leptos::prelude::Owner::new();
        owner.with(|| {
            let state = super::DashboardState::new();
            let sessions = SessionMap::new();
            let chat = ChatState::new();
            state.gateway_url.set(RECOVERY_URL.to_owned());
            provide_context(state);
            provide_context(sessions);
            provide_context(chat);
            let recoveries = Arc::new(Mutex::new(Vec::new()));
            let scheduled = recoveries.clone();
            crate::app::install_connection_recovery(move |epoch| scheduled.lock().unwrap().push(epoch));
            let optional = ("stream.*".to_string(), vec!["stream.reasoning".to_string()]);
            state.subscribed_topics.get_value().lock().unwrap().insert(optional);
            let (tx, mut rx) = futures::channel::mpsc::unbounded();
            state.rpc_tx.set_value(Some(tx));
            let mut pending = PendingRpcs::new();
            let receipt = state.native_auth.get_value().begin();
            let next_subscribes = |rx: &mut futures::channel::mpsc::UnboundedReceiver<super::RpcRequest>, pending: &mut PendingRpcs| {
                let mut ids = BTreeMap::new();
                while let Ok(request) = rx.try_recv() {
                    assert_eq!(request.method, "events.subscribe");
                    let topic = request.params["topics"][0].as_str().unwrap().to_owned();
                    if topic == "stream.*" {
                        assert_eq!(request.params["except"], json!(["stream.reasoning"]));
                    }
                    pending.insert(request.id.clone(), request.response_tx);
                    assert!(ids.insert(topic, request.id).is_none());
                }
                ids
            };
            let respond = |receipt: &_, pending: &mut PendingRpcs, id: &str, success| {
                let payload = if success {
                    json!({"jsonrpc": "2.0", "id": id, "result": {}})
                } else {
                    json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32602, "message": "refused"}})
                };
                state.receive_socket_message(receipt, RECOVERY_URL, false, Some(Ok(payload)), pending).unwrap();
            };
            let send_running_set = |receipt: &_, pending: &mut PendingRpcs, seq, key| {
                let event = json!({"jsonrpc": "2.0", "method": "stream.running_set_changed", "params": {"seq": seq, "running": [key]}});
                state.receive_socket_message(receipt, RECOVERY_URL, false, Some(Ok(event)), pending).unwrap();
            };

            futures::executor::block_on(async {
                assert!(next_subscribes(&mut rx, &mut pending).is_empty());
                let delays = std::cell::RefCell::new(Vec::new());
                let replay = state.authorize_socket(|delay| {
                    delays.borrow_mut().push(delay);
                    std::future::ready(())
                });
                pin_mut!(replay);
                assert!(chat.pending_reattach.get_untracked());
                assert!(poll!(&mut replay).is_pending());
                let ids = next_subscribes(&mut rx, &mut pending);
                assert_eq!(ids.len(), BASE_TOPICS.len() + 1);
                // AppContent installed the handler from the root contexts. An early event
                // is admitted even while the exact running-set subscription is unacknowledged.
                send_running_set(&receipt, &mut pending, 7, "agent:main:main:first");
                assert!(sessions.is_running_session_key("agent:main:main:first"));
                for topic in ["config.**", "alerts.**", "approval.**"] {
                    respond(&receipt, &mut pending, &ids[topic], true);
                }
                respond(&receipt, &mut pending, &ids["stream.running_set_changed"], false);
                assert!(poll!(&mut replay).is_pending());
                assert!(recoveries.lock().unwrap().is_empty());
                let retry = next_subscribes(&mut rx, &mut pending);
                assert_eq!(retry.len(), 1);
                respond(&receipt, &mut pending, &retry["stream.running_set_changed"], true);
                assert!(poll!(&mut replay).is_pending());
                assert_eq!(*recoveries.lock().unwrap(), [1]);
                // A slow optional entry, then an optional failure, leaves recovery and connectivity up.
                respond(&receipt, &mut pending, &ids["stream.*"], false);
                assert_eq!(poll!(&mut replay), Poll::Ready(()));
                assert_eq!(*recoveries.lock().unwrap(), [1]);
                assert!(state.is_connected.get_untracked());
                assert_eq!(*delays.borrow(), [crate::state::reattach::REATTACH_BACKOFF[0]]);

                let replaced = Some(state.begin_socket_reconnect(&receipt, RECOVERY_URL, false, None).unwrap());
                let (tx, mut replaced_rx) = futures::channel::mpsc::unbounded();
                state.rpc_tx.set_value(Some(tx));
                let replaced_replay = state.authorize_socket(|_| std::future::ready(()));
                pin_mut!(replaced_replay);
                assert_eq!(sessions.running_sequence(), None, "reset the sequence before frame ingress");
                assert!(poll!(&mut replaced_replay).is_pending());
                let replaced_ids = next_subscribes(&mut replaced_rx, &mut pending);
                for topic in BASE_TOPICS {
                    // Complete on the old socket, holding the future until the next socket is authorized.
                    respond(&replaced, &mut pending, &replaced_ids[topic], true);
                }
                respond(&replaced, &mut pending, &replaced_ids["stream.*"], true);
                let current = Some(state.begin_socket_reconnect(&replaced, RECOVERY_URL, false, None).unwrap());
                let (tx, mut current_rx) = futures::channel::mpsc::unbounded();
                state.rpc_tx.set_value(Some(tx));
                let delays = std::cell::RefCell::new(Vec::new());
                let current_replay = state.authorize_socket(|delay| {
                    delays.borrow_mut().push(delay);
                    std::future::ready(())
                });
                pin_mut!(current_replay);
                assert!(poll!(&mut current_replay).is_pending());
                let mut ids = next_subscribes(&mut current_rx, &mut pending);
                respond(&replaced, &mut pending, &ids["stream.running_set_changed"], true);
                assert!(pending.contains_key(&ids["stream.running_set_changed"]));
                assert_eq!(poll!(&mut replaced_replay), Poll::Ready(()));
                assert_eq!(state.recovery_subscriptions_epoch.get_untracked(), None);
                assert_eq!(*recoveries.lock().unwrap(), [1]);
                for topic in ["config.**", "alerts.**", "approval.**"] {
                    respond(&current, &mut pending, &ids[topic], true);
                }
                for attempt in 0..=crate::state::reattach::REATTACH_BACKOFF.len() {
                    respond(&current, &mut pending, &ids["stream.running_set_changed"], false);
                    assert!(poll!(&mut current_replay).is_pending());
                    ids = next_subscribes(&mut current_rx, &mut pending);
                    assert_eq!(ids.len(), usize::from(attempt < crate::state::reattach::REATTACH_BACKOFF.len()));
                }
                assert_eq!(*delays.borrow(), crate::state::reattach::REATTACH_BACKOFF);
                assert_eq!(state.recovery_subscriptions_epoch.get_untracked(), None);
                assert_eq!(*recoveries.lock().unwrap(), [1]);
                assert!(state.is_connected.get_untracked());
                assert!(chat.pending_reattach.get_untracked());
            });
        });
        owner.cleanup();
    }

    #[test]
    fn voice_rpc_params_and_epoch_use_the_actual_queue() {
        use crate::api::chat::ChatApi;
        use futures::{FutureExt, StreamExt};
        use leptos::prelude::SetValue;
        let owner = leptos::prelude::Owner::new();
        owner.with(|| {
            let state = super::DashboardState::new();
            let (tx, mut rx) = futures::channel::mpsc::unbounded();
            state.rpc_tx.set_value(Some(tx));
            state.is_connected.set(true);
            state.connection_epoch.set(9);
            let dials = shared_ui_logic::state::SendDials {
                exec_tier: Some("safe".into()),
                thinking: Some("low".into()),
                ..Default::default()
            };
            assert_eq!(
                ChatApi::send_voice_at_epoch(
                    &state, 8, "hello", None, None, None, None, None, &dials
                )
                .now_or_never()
                .unwrap()
                .unwrap_err()
                .message,
                "Gateway connection changed",
            );
            assert!(rx.try_recv().is_err());
            let send = ChatApi::send_voice_at_epoch(
                &state,
                9,
                "hello",
                Some("session"),
                Some("agent"),
                None,
                Some("project"),
                None,
                &dials,
            );
            let abort = ChatApi::abort_voice_at_epoch(&state, 9, "run");
            futures::executor::block_on(async {
                let (reply, ()) = futures::join!(send, async {
                    let req = rx.next().await.unwrap();
                    assert_eq!(req.method, ChatApi::SEND_METHOD);
                    assert_eq!(req.params["voice_input"], true);
                    assert_eq!(req.params["run_only"], true);
                    assert_eq!(req.params["project_id"], "project");
                    assert_eq!(req.params["session_key"], "session");
                    assert_eq!(req.params["agent_id"], "agent");
                    assert_eq!(req.params["exec_tier"], "safe");
                    assert_eq!(req.params["thinking"], "low");
                    req.response_tx
                        .send(Err(super::RpcFailure {
                            code: Some(-32602),
                            message: "test refusal".into(),
                        }))
                        .unwrap();
                });
                assert_eq!(reply.unwrap_err().code, Some(-32602));
                let (reply, ()) = futures::join!(abort, async {
                    let req = rx.next().await.unwrap();
                    assert_eq!(req.method, "chat.abort");
                    assert_eq!(
                        req.params,
                        serde_json::json!({"run_id": "run", "run_only": true})
                    );
                    req.response_tx.send(Ok(serde_json::Value::Null)).unwrap();
                });
                reply.unwrap();
            });
        });
        owner.cleanup();
    }

    #[test]
    fn recorded_gateway_queue_wire_reaches_production_chat_projection() {
        use crate::platform::wide::views::chat::events::subscribe_run_events;
        use crate::platform::wide::views::chat::state::{ChatPhase, ChatState};
        use crate::state::canvas::CanvasState;
        use crate::state::layout::WorkspaceState;
        use crate::state::sessions::SessionMap;
        use leptos::prelude::Owner;

        let owner = Owner::new();
        owner.with(|| {
            // Captured from one real isolated Gateway with steering disabled.
            let frames: Vec<serde_json::Value> = serde_json::from_str(include_str!(
                "../../../qa/fixtures/nsh-panel-parity/queued-wire.json"
            ))
            .unwrap();
            assert_eq!(frames.len(), 3);
            let state = super::DashboardState::new();
            let auth = super::NativeAuthState::default();
            let receipt = auth.begin();
            assert!(super::attempt_current(&receipt));
            state.gateway_url.set("ws://127.0.0.1/ws".to_string());
            let chat = ChatState::new();
            let sessions = SessionMap::new();
            let conversation = sessions.start_new(chat, "main", "Queued wire".to_string());
            let session_key = frames[0]["params"]["session_key"].as_str().unwrap();
            let run_id = frames[0]["params"]["run_id"].as_str().unwrap();
            sessions.set_session_key(conversation, session_key);
            let subscription = subscribe_run_events(
                &state,
                sessions,
                chat,
                WorkspaceState::new(),
                CanvasState::new(),
                || panic!("queue lifecycle unexpectedly requested localized trace context"),
            );
            for (frame, expected) in frames.iter().zip([
                ChatPhase::Queued { ahead: 0 },
                ChatPhase::Thinking,
                ChatPhase::Idle,
            ]) {
                assert!(super::dispatch_received_notification(
                    state,
                    &receipt,
                    "ws://127.0.0.1/ws",
                    frame,
                ));
                assert_eq!(chat.phase.get_untracked(), expected);
                assert_eq!(
                    chat.session_key.get_untracked().as_deref(),
                    Some(session_key)
                );
                if expected.is_busy() {
                    assert_eq!(sessions.route_lookup(run_id), Some(conversation));
                    assert_eq!(chat.active_run_id.get_untracked().as_deref(), Some(run_id));
                }
            }
            assert!(chat.active_run_id.get_untracked().is_none());
            state.unsubscribe_events(subscription);
        });
        owner.cleanup();
    }

    /// Drives the production coverage work and RPC boundary without a global executor.
    pub(crate) struct PtyHarness {
        pub(crate) state: super::DashboardState,
        pub(crate) io: super::PtyCoverageIo,
        pub(crate) effects:
            std::sync::Arc<std::sync::Mutex<Vec<(&'static str, serde_json::Value)>>>,
        jobs: std::sync::Arc<std::sync::Mutex<std::collections::VecDeque<super::PtyCoverageWork>>>,
    }

    impl PtyHarness {
        pub(crate) fn new(state: super::DashboardState) -> Self {
            Self::with_rpc(state, |_, _| {
                async { Ok(serde_json::Value::Null) }.boxed_local()
            })
        }

        pub(crate) fn with_rpc(
            state: super::DashboardState,
            rpc: impl Fn(
                    &'static str,
                    serde_json::Value,
                )
                    -> futures::future::LocalBoxFuture<'static, Result<serde_json::Value, String>>
                + Send
                + Sync
                + 'static,
        ) -> Self {
            let effects = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            let jobs =
                std::sync::Arc::new(std::sync::Mutex::new(std::collections::VecDeque::new()));
            let recorded = effects.clone();
            let scheduled = jobs.clone();
            let io = super::PtyCoverageIo {
                rpc: std::sync::Arc::new(move |method, params| {
                    recorded.lock().unwrap().push((method, params.clone()));
                    rpc(method, params)
                }),
                schedule: std::sync::Arc::new(move |work| {
                    scheduled.lock().unwrap().push_back(work)
                }),
            };
            Self {
                state,
                io,
                effects,
                jobs,
            }
        }

        pub(crate) fn next(&self) -> futures::future::LocalBoxFuture<'static, Result<(), String>> {
            self.jobs
                .lock()
                .unwrap()
                .pop_front()
                .expect("owned coverage work")
                .run()
                .boxed_local()
        }

        pub(crate) fn flush(&self) -> Vec<Result<(), String>> {
            let mut results = Vec::new();
            while !self.jobs.lock().unwrap().is_empty() {
                results.push(futures::executor::block_on(self.next()));
            }
            results
        }

        pub(crate) fn acquire(&self) -> super::PtyTopicLease {
            let mut pending = self
                .state
                .acquire_pty_topic_with_io("pty.screen", self.io.clone())
                .boxed_local();
            assert!(pending.as_mut().now_or_never().is_none());
            assert!(self.flush().iter().all(Result::is_ok));
            futures::executor::block_on(pending).unwrap()
        }

        #[cfg(feature = "panel-modular")]
        pub(crate) fn owner_count_probe(&self) -> impl Fn() -> usize {
            let slots = self.state.pty_topic_coverage.get_value();
            let coverage: Vec<_> = slots.lock().unwrap().values().cloned().collect();
            move || {
                coverage
                    .iter()
                    .map(|slot| slot.owners.load(std::sync::atomic::Ordering::Acquire))
                    .sum()
            }
        }

        pub(crate) fn methods(&self) -> Vec<&'static str> {
            self.effects
                .lock()
                .unwrap()
                .iter()
                .map(|(method, _)| *method)
                .collect()
        }
    }

    #[test]
    fn terminal_coverage_exact_epoch_checks_readiness_before_effects_and_allows_retry() {
        use futures::channel::oneshot;
        use futures::FutureExt;
        use leptos::prelude::Owner;
        Owner::new().with(|| {
            let state = super::DashboardState::new();
            let host = PtyHarness::new(state);
            // A disconnected request must not even poll readiness.
            assert!(
                futures::executor::block_on(state.acquire_pty_topic_at_epoch_with_io(
                    "pty.screen",
                    1,
                    host.io.clone(),
                    async { panic!("waited while disconnected") },
                ))
                .is_err()
            );
            assert!(host.methods().is_empty());
            state.is_connected.set(true);
            state.connection_epoch.set(1);
            let (ack, ready) = oneshot::channel();
            let mut pending = state
                .acquire_pty_topic_at_epoch_with_io("pty.screen", 1, host.io.clone(), async {
                    ready.await.unwrap();
                    Ok(())
                })
                .boxed_local();
            assert!(pending.as_mut().now_or_never().is_none());
            state.connection_epoch.set(2);
            ack.send(()).unwrap();
            assert!(futures::executor::block_on(pending).is_err());
            assert!(host.flush().is_empty());
            assert!(
                host.methods().is_empty(),
                "stale readiness has zero RPC effects"
            );
            assert!(
                futures::executor::block_on(state.acquire_pty_topic_at_epoch_with_io(
                    "pty.screen",
                    1,
                    host.io.clone(),
                    async { Ok(()) },
                ))
                .is_err()
            );
            let mut retry = state
                .acquire_pty_topic_at_epoch_with_io("pty.screen", 2, host.io.clone(), async {
                    Ok(())
                })
                .boxed_local();
            assert!(retry.as_mut().now_or_never().is_none());
            assert_eq!(host.flush(), [Ok(())]);
            let lease = futures::executor::block_on(retry).unwrap();
            assert_eq!(lease.epoch(), 2);
            state.connection_epoch.set(3);
            drop(lease);
            assert_eq!(host.flush(), [Ok(())]);
            assert_eq!(
                host.methods(),
                ["events.subscribe"],
                "no replacement unsubscribe"
            );
        });
    }

    #[test]
    fn terminal_queue_counts_escaped_serialized_bytes_and_keeps_loss_sticky() {
        let mut queue = super::TerminalEventQueue::default();
        let exact = || super::GatewayEvent {
            topic: "pty.screen".into(),
            data: serde_json::Value::String("\n".repeat((8 * 1024 * 1024 - 32) / 2)),
        };
        queue.enqueue(exact());
        assert_eq!(queue.drain().unwrap().len(), 1, "exactly 8 MiB is admitted");
        queue.enqueue(exact());
        queue.enqueue(super::GatewayEvent {
            topic: "pty.screen".into(),
            data: serde_json::Value::Null,
        });
        // An ordinary frame after loss must not hide it or escape as partial data.
        queue.enqueue(super::GatewayEvent {
            topic: "pty.screen".into(),
            data: serde_json::json!({"seq":1}),
        });
        assert!(queue.drain().is_err());
        assert!(queue.drain().unwrap().is_empty());
        queue.enqueue(super::GatewayEvent {
            topic: "pty.screen".into(),
            data: serde_json::Value::Null,
        });
        assert_eq!(queue.drain().unwrap().len(), 1);
    }

    fn pty_fixture() -> (leptos::prelude::Owner, PtyHarness) {
        use leptos::prelude::Set;
        let owner = leptos::prelude::Owner::new();
        let state = owner.with(super::DashboardState::new);
        state.is_connected.set(true);
        state.connection_epoch.set(1);
        (owner, PtyHarness::new(state))
    }

    use futures::FutureExt;

    #[test]
    fn pty_coverage_shared_consumers_release_only_the_last_owner() {
        let (_owner, host) = pty_fixture();
        let first = host.acquire();
        let second = host.acquire();
        assert_eq!(first.epoch(), 1);
        assert_eq!(host.methods(), ["events.subscribe"]);
        drop(first);
        assert!(host.flush().is_empty());
        assert_eq!(host.methods(), ["events.subscribe"]);
        drop(second);
        assert_eq!(host.flush(), [Ok(())]);
        assert_eq!(host.methods(), ["events.subscribe", "events.unsubscribe"]);
        assert!(host
            .effects
            .lock()
            .unwrap()
            .iter()
            .all(|(_, params)| params == &super::topics_request("pty.screen", &[])));
    }

    #[test]
    fn pty_coverage_same_epoch_reacquire_before_queued_release_keeps_coverage() {
        let (_owner, host) = pty_fixture();
        drop(host.acquire());
        let mut next = host
            .state
            .acquire_pty_topic_with_io("pty.screen", host.io.clone())
            .boxed_local();
        assert!(next.as_mut().now_or_never().is_none());
        assert!(host.flush().iter().all(Result::is_ok));
        let next = futures::executor::block_on(next).unwrap();
        assert_eq!(host.methods(), ["events.subscribe"]);
        drop(next);
        assert_eq!(host.flush(), [Ok(())]);
        assert_eq!(host.methods(), ["events.subscribe", "events.unsubscribe"]);
    }

    #[test]
    fn pty_coverage_same_epoch_reacquire_waits_for_pending_unsubscribe_then_subscribes() {
        let (_owner, base) = pty_fixture();
        let (tx, rx) = futures::channel::oneshot::channel();
        let reply = std::sync::Mutex::new(Some(rx));
        let host = PtyHarness::with_rpc(base.state, move |method, _| {
            let reply = (method == "events.unsubscribe")
                .then(|| reply.lock().unwrap().take())
                .flatten();
            async move {
                if let Some(reply) = reply {
                    reply.await.unwrap()
                } else {
                    Ok(serde_json::Value::Null)
                }
            }
            .boxed_local()
        });
        drop(host.acquire());
        let mut release = host.next();
        assert!(release.as_mut().now_or_never().is_none());
        let mut acquire = host
            .state
            .acquire_pty_topic_with_io("pty.screen", host.io.clone())
            .boxed_local();
        assert!(acquire.as_mut().now_or_never().is_none());
        let mut worker = host.next();
        assert!(worker.as_mut().now_or_never().is_none());
        assert_eq!(host.methods(), ["events.subscribe", "events.unsubscribe"]);
        tx.send(Ok(serde_json::Value::Null)).unwrap();
        assert_eq!(futures::executor::block_on(release), Ok(()));
        assert_eq!(futures::executor::block_on(worker), Ok(()));
        let lease = futures::executor::block_on(acquire).unwrap();
        assert_eq!(
            host.methods(),
            ["events.subscribe", "events.unsubscribe", "events.subscribe"]
        );
        drop(lease);
        assert_eq!(host.flush(), [Ok(())]);
    }

    #[test]
    fn pty_coverage_cancelled_pending_acquire_still_finishes_and_releases() {
        let (_owner, base) = pty_fixture();
        let (tx, rx) = futures::channel::oneshot::channel();
        let reply = std::sync::Mutex::new(Some(rx));
        let host = PtyHarness::with_rpc(base.state, move |method, _| {
            let reply = (method == "events.subscribe")
                .then(|| reply.lock().unwrap().take())
                .flatten();
            async move {
                if let Some(reply) = reply {
                    reply.await.unwrap()
                } else {
                    Ok(serde_json::Value::Null)
                }
            }
            .boxed_local()
        });
        let mut acquire = host
            .state
            .acquire_pty_topic_with_io("pty.screen", host.io.clone())
            .boxed_local();
        assert!(acquire.as_mut().now_or_never().is_none());
        let mut worker = host.next();
        assert!(worker.as_mut().now_or_never().is_none());
        drop(acquire);
        tx.send(Ok(serde_json::Value::Null)).unwrap();
        assert_eq!(futures::executor::block_on(worker), Ok(()));
        assert_eq!(host.flush(), [Ok(())]);
        assert_eq!(host.methods(), ["events.subscribe", "events.unsubscribe"]);
    }

    #[test]
    fn pty_coverage_old_epoch_drop_cannot_release_replacement() {
        use leptos::prelude::Set;
        let (_owner, host) = pty_fixture();
        let old = host.acquire();
        host.state.connection_epoch.set(2);
        let current = host.acquire();
        assert_eq!(current.epoch(), 2);
        drop(old);
        assert_eq!(host.flush(), [Ok(())]);
        assert_eq!(host.methods(), ["events.subscribe", "events.subscribe"]);
        drop(current);
        assert_eq!(host.flush(), [Ok(())]);
        assert_eq!(
            host.methods(),
            ["events.subscribe", "events.subscribe", "events.unsubscribe"]
        );
    }

    #[test]
    fn pty_coverage_stale_subscribe_reply_never_publishes_lease_or_unsubscribes_new_epoch() {
        use leptos::prelude::Set;
        let (_owner, base) = pty_fixture();
        let (tx, rx) = futures::channel::oneshot::channel();
        let reply = std::sync::Mutex::new(Some(rx));
        let host = PtyHarness::with_rpc(base.state, move |_, _| {
            let reply = reply.lock().unwrap().take();
            async move {
                if let Some(reply) = reply {
                    reply.await.unwrap()
                } else {
                    Ok(serde_json::Value::Null)
                }
            }
            .boxed_local()
        });
        let mut old = host
            .state
            .acquire_pty_topic_with_io("pty.screen", host.io.clone())
            .boxed_local();
        assert!(old.as_mut().now_or_never().is_none());
        let mut worker = host.next();
        assert!(worker.as_mut().now_or_never().is_none());
        host.state.connection_epoch.set(2);
        let current = host.acquire();
        tx.send(Ok(serde_json::Value::Null)).unwrap();
        assert_eq!(futures::executor::block_on(worker), Ok(()));
        assert!(futures::executor::block_on(old).is_err());
        assert_eq!(host.flush(), [Ok(())]);
        assert_eq!(host.methods(), ["events.subscribe", "events.subscribe"]);
        drop(current);
        assert_eq!(host.flush(), [Ok(())]);
    }

    #[test]
    fn pty_coverage_unsubscribe_failure_is_reported_and_new_owner_requires_confirmation() {
        let (_owner, base) = pty_fixture();
        let fail = std::sync::atomic::AtomicBool::new(true);
        let host = PtyHarness::with_rpc(base.state, move |method, _| {
            let fail = method == "events.unsubscribe"
                && fail.swap(false, std::sync::atomic::Ordering::SeqCst);
            async move {
                if fail {
                    Err("test release failure".into())
                } else {
                    Ok(serde_json::Value::Null)
                }
            }
            .boxed_local()
        });
        drop(host.acquire());
        assert_eq!(host.flush(), [Err("test release failure".into())]);
        let next = host.acquire();
        assert_eq!(
            host.methods(),
            ["events.subscribe", "events.unsubscribe", "events.subscribe"]
        );
        drop(next);
        assert_eq!(host.flush(), [Ok(())]);
    }

    #[test]
    fn pty_coverage_recorded_owner_and_lease_release_do_not_erase_each_other() {
        let (_owner, host) = pty_fixture();
        futures::executor::block_on(
            host.state
                .subscribe_pty_recorded("pty.screen", host.io.clone()),
        )
        .unwrap();
        let lease = host.acquire();
        drop(lease);
        assert_eq!(host.flush(), [Ok(())]);
        assert_eq!(host.methods(), ["events.subscribe"]);
        let ledger = host.state.subscribed_topics.get_value();
        assert!(ledger
            .lock()
            .unwrap()
            .contains(&("pty.screen".into(), Vec::new())));
        let lease = host.acquire();
        futures::executor::block_on(
            host.state
                .unsubscribe_pty_recorded("pty.screen", host.io.clone()),
        )
        .unwrap();
        assert_eq!(host.methods(), ["events.subscribe"]);
        assert!(!ledger
            .lock()
            .unwrap()
            .contains(&("pty.screen".into(), Vec::new())));
        drop(lease);
        assert_eq!(host.flush(), [Ok(())]);
        assert_eq!(host.methods(), ["events.subscribe", "events.unsubscribe"]);
    }

    #[test]
    fn pty_coverage_cleanup_after_connection_owner_disposal_sends_nothing() {
        let (owner, host) = pty_fixture();
        let lease = host.acquire();
        owner.cleanup();
        drop(lease);
        assert_eq!(host.flush(), [Ok(())]);
        assert_eq!(host.methods(), ["events.subscribe"]);
    }

    #[test]
    fn telecom_poll_needs_initial_success_and_stops_on_role_refusal() {
        use super::{telecom_poll_continues, RpcFailure};
        let transport = Some(Err(RpcFailure {
            code: None,
            message: "temporary disconnect".into(),
        }));
        let denied = Some(Err(RpcFailure {
            code: Some(aleph_protocol::jsonrpc::AUTH_REQUIRED),
            message: "authenticated operator required".into(),
        }));
        assert!(telecom_poll_continues(false, &None)); // another fetch owns the gate
        assert!(telecom_poll_continues(false, &Some(Ok(()))));
        assert!(!telecom_poll_continues(false, &transport));
        assert!(telecom_poll_continues(true, &transport));
        assert!(!telecom_poll_continues(true, &denied));
    }

    /// The defect this floor exists to stop, stated as the predicate: a request
    /// issued while the socket is still connecting must **wait**, not fail.
    ///
    /// Before this, `rpc_call` answered "not connected" with an `Err` that was
    /// indistinguishable from a verdict about the call, and every mount-time
    /// load in the Panel inherited it. A cold load of `/settings/general` (URL
    /// or refresh — not SPA navigation) lost that race every time, showed
    /// "gateway unavailable", rendered its initial defaults as though they were
    /// the stored config, and never retried.
    #[test]
    fn a_request_issued_before_the_handshake_waits_instead_of_failing() {
        assert_eq!(
            gateway_readiness(false, false),
            GatewayReadiness::TooEarly,
            "still connecting is not a verdict — parking is the only honest answer"
        );
    }

    #[test]
    fn an_authorized_socket_is_never_delayed() {
        assert_eq!(gateway_readiness(true, false), GatewayReadiness::Ready);
        // needs_token is stale-but-set on the tick after a successful retry;
        // `is_connected` wins, so a warm Panel never parks.
        assert_eq!(gateway_readiness(true, true), GatewayReadiness::Ready);
    }

    /// Waiting is only right while something is still trying. Behind the login
    /// wall nothing is: only the user entering a credential changes the state,
    /// so parking every request for the full budget would turn `TokenWall` into
    /// a screen full of spinners.
    #[test]
    fn the_login_wall_fails_fast_instead_of_parking() {
        assert_eq!(gateway_readiness(false, true), GatewayReadiness::Walled);
    }

    /// The floor gates on authorization, not on "a channel exists".
    ///
    /// `connect()` installs `rpc_tx` *before* it runs the handshake, so those
    /// two states are not interchangeable: admitting on the channel alone would
    /// write requests to an unauthorized socket. This pins the choice, because
    /// `rpc_tx.is_some()` is the tempting reading of "connected" and it is
    /// wrong in exactly the window this code exists to cover.
    #[test]
    fn readiness_is_not_merely_that_the_channel_exists() {
        // The handshake window: channel installed, not yet authorized.
        assert_ne!(
            gateway_readiness(false, false),
            GatewayReadiness::Ready,
            "an unauthorized socket must not be treated as ready"
        );
    }

    /// The marker must not read as a verdict to any of the classifiers that
    /// sort failures for the UI, or "we never asked" becomes an answer again.
    #[test]
    fn the_not_ready_marker_is_not_a_permission_verdict() {
        assert!(!crate::components::admin_refusal::is_admin_refusal(
            GATEWAY_NOT_READY
        ));
        assert!(
            !GATEWAY_NOT_READY.is_empty(),
            "an empty marker would make every framed error indistinguishable"
        );
    }

    fn ledger(patterns: &[&str]) -> BTreeSet<super::LedgerEntry> {
        patterns
            .iter()
            .map(|p| ((*p).to_string(), Vec::new()))
            .collect()
    }

    fn replayed(replay: &[super::LedgerEntry], topic: &str) -> bool {
        replay.iter().any(|(t, _)| t == topic)
    }

    /// The reconnect replay re-sends a carve-out with its topic. Drives the
    /// replay step the reconnect handler runs (`replay_subscriptions` over
    /// `replay_set` of the ledger) and reads what it puts on the wire — not
    /// the ledger — because a carve-out that is filed but not re-sent is lost
    /// on the first reconnect and the phone gets every reasoning frame again.
    #[test]
    fn a_reconnect_resends_the_carve_out_with_its_topic() {
        let reasoning = aleph_protocol::STREAM_REASONING_TOPIC.to_string();
        let mut set = ledger(&["team.*"]);
        set.insert(("stream.*".to_string(), vec![reasoning.clone()]));
        let mut sent = Vec::new();
        let failed =
            futures::executor::block_on(replay_subscriptions(replay_set(&set), |_, params| {
                sent.push(params);
                std::future::ready(Ok(serde_json::Value::Null))
            }));
        assert!(failed.is_empty());
        let wire = |topic: &str, except: Vec<String>| {
            serde_json::to_value(aleph_protocol::TopicsRequest::new(
                vec![topic.to_string()],
                except,
            ))
            .unwrap()
        };
        assert!(
            sent.contains(&wire("stream.*", vec![reasoning])),
            "the phone's carve-out must be re-sent: {sent:?}"
        );
        assert!(sent.contains(&wire("team.*", vec![])), "{sent:?}");
    }

    // ---- Subscription ledger: records successes only, fenced by epoch ----

    fn entry(topic: &str) -> super::LedgerEntry {
        (topic.to_string(), Vec::new())
    }

    fn new_ledger() -> std::sync::Mutex<BTreeSet<super::LedgerEntry>> {
        std::sync::Mutex::new(BTreeSet::new())
    }

    fn ledger_topics(l: &std::sync::Mutex<BTreeSet<super::LedgerEntry>>) -> Vec<String> {
        l.lock().unwrap().iter().map(|(t, _)| t.clone()).collect()
    }

    fn ok_reply() -> std::future::Ready<Result<serde_json::Value, RpcFailure>> {
        std::future::ready(Ok(serde_json::Value::Null))
    }

    /// The defect: the ledger was written BEFORE the RPC, so a subscribe the
    /// server never accepted was replayed as if it had succeeded.
    #[test]
    fn a_successful_subscribe_is_filed_in_the_ledger() {
        let l = new_ledger();
        let r = futures::executor::block_on(subscribe_recorded(
            &l,
            entry("approval.**"),
            3,
            || Some(3),
            ok_reply(),
        ));
        assert_eq!(r, Ok(()));
        assert_eq!(ledger_topics(&l), vec!["approval.**".to_string()]);
    }

    #[test]
    fn a_failed_subscribe_leaves_no_ledger_entry() {
        let l = new_ledger();
        let r = futures::executor::block_on(subscribe_recorded(
            &l,
            entry("approval.**"),
            3,
            || Some(3),
            std::future::ready(Err(RpcFailure::local("Request timed out"))),
        ));
        assert!(matches!(r, Err(SubscribeError::Rpc(_))), "{r:?}");
        assert!(
            ledger_topics(&l).is_empty(),
            "a failure must not be replayed"
        );
    }

    /// A reply that lands after a reconnect was issued on the old socket; it
    /// says nothing about the new socket's (empty) server-side filter.
    #[test]
    fn a_stale_epoch_success_does_not_touch_the_ledger() {
        let l = new_ledger();
        let r = futures::executor::block_on(subscribe_recorded(
            &l,
            entry("config.**"),
            3,
            || Some(4),
            ok_reply(),
        ));
        assert_eq!(r, Err(SubscribeError::Superseded));
        assert!(ledger_topics(&l).is_empty());
    }

    /// Disconnected at reply time is the same verdict as a newer epoch.
    #[test]
    fn a_success_after_the_socket_dropped_does_not_touch_the_ledger() {
        let l = new_ledger();
        let r = futures::executor::block_on(subscribe_recorded(
            &l,
            entry("config.**"),
            3,
            || None,
            ok_reply(),
        ));
        assert_eq!(r, Err(SubscribeError::Superseded));
        assert!(ledger_topics(&l).is_empty());
    }

    #[test]
    fn a_duplicate_successful_subscribe_keeps_one_entry() {
        let l = new_ledger();
        for _ in 0..2 {
            futures::executor::block_on(subscribe_recorded(
                &l,
                entry("alerts.**"),
                1,
                || Some(1),
                ok_reply(),
            ))
            .unwrap();
        }
        assert_eq!(ledger_topics(&l).len(), 1);
    }

    /// The carve-out is part of the key: the phone's `stream.*` minus
    /// reasoning and a plain `stream.*` are two successful subscriptions.
    #[test]
    fn the_carve_out_is_part_of_the_recorded_key() {
        let l = new_ledger();
        let phone = ("stream.*".to_string(), vec!["stream.reasoning".to_string()]);
        for e in [entry("stream.*"), phone] {
            futures::executor::block_on(subscribe_recorded(&l, e, 1, || Some(1), ok_reply()))
                .unwrap();
        }
        assert_eq!(l.lock().unwrap().len(), 2);
    }

    /// Reconnect replay re-offers the successes (plus the always-seeded base
    /// topics) and nothing that never succeeded.
    #[test]
    fn replay_only_replays_successful_entries() {
        let l = new_ledger();
        futures::executor::block_on(subscribe_recorded(
            &l,
            entry("browser.live.resource"),
            1,
            || Some(1),
            ok_reply(),
        ))
        .unwrap();
        let _ = futures::executor::block_on(subscribe_recorded(
            &l,
            entry("browser.live.closed"),
            1,
            || Some(1),
            std::future::ready(Err(RpcFailure::local("boom"))),
        ));
        let _ = futures::executor::block_on(subscribe_recorded(
            &l,
            entry("session.artifact"),
            1,
            || Some(2),
            ok_reply(),
        ));
        let snapshot = l.lock().unwrap().clone();
        let replay = replay_set(&snapshot);
        assert!(replayed(&replay, "browser.live.resource"));
        assert!(!replayed(&replay, "browser.live.closed"), "{replay:?}");
        assert!(!replayed(&replay, "session.artifact"), "{replay:?}");
        for base in BASE_TOPICS {
            assert!(replayed(&replay, base), "{base} is always seeded");
        }
    }

    /// The console line carries the topic and an error KIND only: never the
    /// server's message (which may echo params, URLs or credentials).
    #[test]
    fn the_diagnostic_names_topic_and_kind_but_not_the_message() {
        let secret = "ticket=abc123 url=ws://h/?token=xyz";
        let server = Err(SubscribeError::Rpc(RpcFailure {
            code: Some(-32000),
            message: secret.to_string(),
        }));
        let local = Err(SubscribeError::Rpc(RpcFailure::local(secret)));
        let stale = Err(SubscribeError::Superseded);
        let ok = Ok(());
        let lines = [
            subscribe_diagnostic("approval.**", &ok),
            subscribe_diagnostic("approval.**", &server),
            subscribe_diagnostic("approval.**", &local),
            subscribe_diagnostic("approval.**", &stale),
        ];
        for line in &lines {
            assert!(line.contains("approval.**"), "{line}");
            for leak in ["abc123", "token", "ws://", "ticket", "-32000"] {
                assert!(!line.contains(leak), "{line} leaks {leak}");
            }
        }
        assert!(lines[0].contains("ok"));
        assert!(lines[1].contains("server"));
        assert!(lines[2].contains("local"));
        assert!(lines[3].contains("superseded"));
    }

    /// A request is filed as pending BEFORE it is sent, so no reply can arrive
    /// for an id nobody is waiting for; the send closure observes the map.
    #[test]
    fn a_request_is_registered_before_it_is_sent() {
        let mut pending = PendingRpcs::new();
        let (tx, mut rx) = futures::channel::oneshot::channel();
        let mut registered_at_send = false;
        futures::executor::block_on(send_tracked(
            &mut pending,
            "7".to_string(),
            tx,
            |p| {
                registered_at_send = p.contains_key("7");
                std::future::ready(Ok::<(), String>(()))
            },
            RpcFailure::local,
        ));
        assert!(
            registered_at_send,
            "must be registered when the send starts"
        );
        assert!(pending.contains_key("7"), "stays pending until the reply");
        assert!(rx.try_recv().unwrap().is_none(), "nothing answered yet");
    }

    /// A failed send removes the entry and answers the caller once, with the
    /// failure `on_error` minted (no code: it is local, not a server verdict).
    #[test]
    fn a_failed_send_unregisters_and_answers_the_caller() {
        let mut pending = PendingRpcs::new();
        let (tx, mut rx) = futures::channel::oneshot::channel();
        futures::executor::block_on(send_tracked(
            &mut pending,
            "8".to_string(),
            tx,
            |_| std::future::ready(Err::<(), &str>("closed")),
            |e| RpcFailure::local(format!("could not send: {e}")),
        ));
        assert!(pending.is_empty(), "a failed send must not leak an entry");
        assert_eq!(
            rx.try_recv().unwrap().unwrap().unwrap_err(),
            RpcFailure::local("could not send: closed")
        );
    }

    /// The approval seed is discarded when the socket was replaced or an event
    /// already delivered a newer list; otherwise it applies.
    #[test]
    fn a_stale_approval_seed_is_discarded() {
        assert!(approval_seed_applies(3, 3, 0, 0));
        assert!(!approval_seed_applies(3, 4, 0, 0), "new connection");
        assert!(!approval_seed_applies(3, 3, 0, 1), "newer event refetch");
    }

    /// The reconnect replay is also a *narrowing*: an empty gateway-side filter
    /// receives every frame, so whatever we replay becomes the whole filter.
    /// A component-owned topic missing from the replay is therefore killed, not
    /// merely un-restored — this is what silently stopped `stream.*` after the
    /// first reconnect while the connection indicator stayed green.
    #[test]
    fn a_reconnect_replays_component_topics_not_just_the_base_set() {
        let replay = replay_set(&ledger(&[
            "stream.*",
            "team.*",
            "team.*.task.*",
            "config.**",
        ]));
        for topic in ["stream.*", "team.*", "team.*.task.*"] {
            assert!(
                replayed(&replay, topic),
                "{topic} must survive a reconnect; it has no component to re-subscribe it \
                 (ChatView is never unmounted)"
            );
        }
    }

    /// The three app-level topics have no owning component, so they must be
    /// seeded even on the very first connect when the ledger is still empty.
    #[test]
    fn the_base_set_is_replayed_even_with_an_empty_ledger() {
        let replay = replay_set(&BTreeSet::new());
        for base in BASE_TOPICS {
            assert!(replayed(&replay, base), "{base} must be seeded");
        }
    }

    /// Unsubscribing removes the pattern from the ledger, so an unmounted
    /// component's topic must not be resurrected by the next reconnect.
    #[test]
    fn an_unsubscribed_topic_is_not_replayed() {
        let mut set = ledger(&["stream.*", "voice.transcribe.delta"]);
        set.remove(&("voice.transcribe.delta".to_string(), Vec::new()));
        let replay = replay_set(&set);
        assert!(replayed(&replay, "stream.*"));
        assert!(
            !replayed(&replay, "voice.transcribe.delta"),
            "an unsubscribed topic must stay unsubscribed across a reconnect"
        );
    }

    /// What `scrub_credentials_from_url` actually strips — both credential
    /// params, not just the legacy one.
    const CREDENTIAL_PARAMS: &[&str] = &["token=", "bt="];

    #[test]
    fn stripping_the_only_param_collapses_to_empty() {
        assert_eq!(strip_params("?token=aleph-abc", CREDENTIAL_PARAMS), "");
        assert_eq!(strip_params("token=aleph-abc", CREDENTIAL_PARAMS), "");
        assert_eq!(strip_params("?bt=aleph-bt-abc", CREDENTIAL_PARAMS), "");
    }

    #[test]
    fn stripping_keeps_other_params() {
        assert_eq!(
            strip_params("?token=aleph-abc&view=chat", CREDENTIAL_PARAMS),
            "view=chat"
        );
        assert_eq!(
            strip_params("?view=chat&token=aleph-abc", CREDENTIAL_PARAMS),
            "view=chat"
        );
        assert_eq!(
            strip_params("?a=1&bt=aleph-bt-abc&b=2", CREDENTIAL_PARAMS),
            "a=1&b=2"
        );
    }

    #[test]
    fn stripping_is_a_noop_without_credentials() {
        assert_eq!(strip_params("?view=chat", CREDENTIAL_PARAMS), "view=chat");
        assert_eq!(strip_params("", CREDENTIAL_PARAMS), "");
        assert_eq!(strip_params("?", CREDENTIAL_PARAMS), "");
    }

    #[test]
    fn credentials_are_classified_by_their_wire_prefix() {
        assert_eq!(
            classify_credential("aleph-bt-1234"),
            SubmittedCredential::BootstrapTicket
        );
        assert_eq!(
            classify_credential("aleph-dt-1234"),
            SubmittedCredential::DeviceToken
        );
        assert_eq!(
            classify_credential("aleph-1234"),
            SubmittedCredential::SharedToken
        );
    }

    #[test]
    fn a_pasted_ticket_becomes_a_bt_query_and_drops_stale_credentials() {
        // Typing the code off a QR must reach the same `?bt=` path as scanning it.
        assert_eq!(
            query_with_bootstrap_ticket("", "aleph-bt-1"),
            "bt=aleph-bt-1"
        );
        assert_eq!(
            query_with_bootstrap_ticket("?view=chat", "aleph-bt-1"),
            "view=chat&bt=aleph-bt-1"
        );
        // A stale/expired credential in the URL would otherwise shadow the one
        // just typed, because the URL wins over localStorage.
        assert_eq!(
            query_with_bootstrap_ticket("?bt=aleph-bt-expired&token=aleph-old", "aleph-bt-1"),
            "bt=aleph-bt-1"
        );
    }

    #[test]
    fn https_page_yields_wss() {
        assert_eq!(
            ws_url_for("https:", "app.example.com").unwrap(),
            "wss://app.example.com/ws"
        );
    }

    #[test]
    fn loopback_http_yields_ws() {
        assert_eq!(
            ws_url_for("http:", "127.0.0.1:18790").unwrap(),
            "ws://127.0.0.1:18790/ws"
        );
        assert_eq!(
            ws_url_for("http:", "localhost:18790").unwrap(),
            "ws://localhost:18790/ws"
        );
    }

    #[test]
    fn remote_http_is_refused() {
        assert!(ws_url_for("http:", "app.example.com").is_err());
        assert!(ws_url_for("http:", "203.0.113.9:18790").is_err());
    }

    /// The message loop's one error-parsing decision: both halves of a real
    /// JSON-RPC error object survive into [`RpcFailure`]. The projection in
    /// `rpc_call` (`message` alone) is one `map_err` away from this value, so
    /// this test also pins the bytes every legacy `String` consumer receives.
    #[test]
    fn a_wire_error_keeps_both_its_code_and_its_message() {
        let failure = super::parse_rpc_error(&serde_json::json!({
            "code": -32031,
            "message": "Failed to apply canvas ops: revision conflict: canvas is at revision 7",
        }));
        assert_eq!(failure.code, Some(-32031));
        assert_eq!(
            failure.message,
            "Failed to apply canvas ops: revision conflict: canvas is at revision 7"
        );
    }

    /// A code the wire never carried — and one that cannot fit `i32` (the
    /// wire is untrusted input) — both degrade to `None` rather than to some
    /// invented number a classifier might branch on.
    #[test]
    fn a_missing_or_oversized_code_degrades_to_none() {
        let missing = super::parse_rpc_error(&serde_json::json!({ "message": "boom" }));
        assert_eq!(missing.code, None);
        assert_eq!(missing.message, "boom");

        let oversized = super::parse_rpc_error(&serde_json::json!({
            "code": i64::from(i32::MAX) + 1,
            "message": "boom",
        }));
        assert_eq!(oversized.code, None);
    }

    /// Locally-minted failures (socket not up, timeout, closed channel) can
    /// never impersonate a server verdict: `RpcFailure::local` has no code by
    /// construction, so a code-branching caller treats them as "not asked".
    #[test]
    fn a_local_failure_never_carries_a_code() {
        let failure = super::RpcFailure::local("Request timed out");
        assert_eq!(failure.code, None);
        assert_eq!(failure.message, "Request timed out");
    }

    /// `with_owner` analogue to the one in `state::sessions::tests`: signals
    /// need a current Owner to allocate under, even when they are only read
    /// with `get_untracked`. The state tests already prove this; doing it
    /// again here would just be a copy — `DashboardState::new` does its own
    /// allocation, so a plain local is sufficient.
    fn with_owner<T>(f: impl FnOnce() -> T) -> T {
        let owner = leptos::prelude::Owner::new();
        owner.set();
        f()
    }

    /// `connection_epoch` is the single dependency every "reconnect-handler"
    /// Effect tracks: it ticks once per successful handshake, and any handler
    /// that reads it must see a STRICTLY INCREASING sequence, because Effects
    /// distinguish "re-run" from "still the same epoch" by value comparison.
    ///
    /// The T2.7 guard pins the contract that the only writer
    /// (`connection_epoch.update(|n| *n += 1)` in the handshake path) is the
    /// only writer — a refactor that turned it into a snapshot of an external
    /// counter, or that accidentally allowed a decrement on disconnect, would
    /// silently break every reconnect-driven Effect across the panel
    /// (`app.rs`, `chat_sidebar.rs`, `chat/state/mod.rs::pending_reattach`).
    #[test]
    fn received_notification_rejects_old_receipts_before_subscriber_effects() {
        with_owner(|| {
            let dash = super::DashboardState::new();
            dash.gateway_url.set("ws://127.0.0.1:18790/ws".to_string());
            let clock =
                std::sync::Arc::new(crate::api::native_credentials::AttemptClock::default());
            let old = Some(crate::api::native_credentials::AttemptClock::begin(&clock).unwrap());
            let effects = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let recorded = effects.clone();
            dash.subscribe_events(move |_| {
                recorded.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            });
            let frame = serde_json::json!({"method": "stream.response_chunk", "params": {"run_id": "run-a", "content": "late"}});
            let current =
                Some(crate::api::native_credentials::AttemptClock::begin(&clock).unwrap());
            assert!(!super::dispatch_received_notification(
                dash,
                &old,
                "ws://127.0.0.1:18790/ws",
                &frame
            ));
            assert_eq!(effects.load(std::sync::atomic::Ordering::SeqCst), 0);
            assert!(super::dispatch_received_notification(
                dash,
                &current,
                "ws://127.0.0.1:18790/ws",
                &frame
            ));
            assert_eq!(effects.load(std::sync::atomic::Ordering::SeqCst), 1);
        });
    }

    #[test]
    fn connection_epoch_is_monotone_across_reconnect() {
        with_owner(|| {
            let dash = super::DashboardState::new();
            let e0 = dash.connection_epoch.get_untracked();
            dash.connection_epoch.update(|n| *n += 1);
            let e1 = dash.connection_epoch.get_untracked();
            dash.connection_epoch.update(|n| *n += 1);
            let e2 = dash.connection_epoch.get_untracked();
            dash.connection_epoch.update(|n| *n += 1);
            let e3 = dash.connection_epoch.get_untracked();
            assert!(
                e1 > e0 && e2 > e1 && e3 > e2,
                "every reconnect must strictly increase the epoch (got {e0} → {e1} → {e2} → {e3})"
            );
        });
    }
}
