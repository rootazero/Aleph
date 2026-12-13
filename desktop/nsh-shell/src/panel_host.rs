//! The desktop side of the TSX Panel's `nsh/host` contract
//! (`interfaces/panel/web/host.js` is the Web side; both answer the same
//! functions with the same shapes):
//!
//! - `aleph.rpc` `{ method, params, voice_binding? }` -> `{ result }` | `{ error: { code, message } }`
//!   Voice RPCs carry a host-only binding to the current authenticated link.
//! - `aleph.pair` accepts a bootstrap ticket, device token, or legacy shared
//!   token. The Panel persists long-lived tokens in NSH Storage.
//! - `aleph.connect` reconnects with a Panel-supplied token; Local Desktop IPC
//!   needs no token because the operating system authenticates the same user.
//! - `aleph.disconnect` retires this Panel's current client connection
//! - `aleph.connection` -> the current connection state
//! - event `aleph.connection` `{ state, endpoint, subject, pairing, voice_binding? }`
//! - `aleph.voice.availability` describes the native mount, not permission or STT setup
//! - event `aleph.voice.visibility` `{ visible }`
//! - event `aleph.event` `{ topic, data }`: a live Gateway event (negotiated
//!   `live_events`), or the host's own `connection.stale` when the client
//!   dropped frames — the Panel then refetches instead of trusting its view
//! - `aleph.autostart.status` and `aleph.autostart.set` are local desktop calls
//! - `aleph.localRestartStatus` and `aleph.localRestart` take null arguments;
//!   `aleph.localRestart.changed` carries the same native restart status
//!   that return `AutostartStatus` for this app's login item.
//!
//! Local uses Desktop IPC when supported. Remote authorizes a token over the
//! Gateway WebSocket and uses NSH Storage for persistence.

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;

use aleph_client::{AlephClient, CliError, CliResult, TopicEvent};
use aleph_protocol::panel::PANEL_HOST_UNAVAILABLE;
use aleph_protocol::panel_shell::AutostartStatus;
use aleph_protocol::system_hello::{ClientHello, Feature, HelloParams, ProtocolVersion};
use aleph_protocol::StreamEvent;
use nsh_engine::{HostCall, HostChannel};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::{mpsc, OwnedSemaphorePermit, Semaphore};
use uuid::Uuid;

mod appearance;
pub(crate) mod artifact_save;
mod layout_storage;
mod remote;
mod voice;
use voice::{CaptureOwner, VoiceSlots};

/// The Desktop IPC socket of an already-running Gateway (an absolute path).
#[cfg(feature = "tsx-panel")]
pub(crate) const IPC_ENV: &str = "ALEPH_SHELL_PANEL_IPC";

pub(crate) const PANEL_APP_ID: &str = "com.aleph.panel";

/// The endpoint the Panel keys its saved layout by. Not the socket path: the
/// Gateway binds a fresh path on every start, and the layout must survive one.
const ENDPOINT: &str = "desktop-ipc";

const VOICE_AVAILABILITY: &str = "aleph.voice.availability";
const VOICE_VISIBILITY: &str = "aleph.voice.visibility";
const AUTOSTART_STATUS: &str = "aleph.autostart.status";
const AUTOSTART_SET: &str = "aleph.autostart.set";
const FUNCTIONS: &[&str] = &[
    appearance::METHOD,
    "aleph.rpc",
    "aleph.pair",
    "aleph.connect",
    "aleph.disconnect",
    "aleph.connection",
    VOICE_AVAILABILITY,
    artifact_save::BINDING_METHOD,
    layout_storage::READ,
    layout_storage::WRITE,
];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetAutostart {
    enabled: bool,
}

struct AutostartCall {
    id: Uuid,
    enabled: Option<bool>,
    call: HostCall,
}

const CALL_TIMEOUT: Duration = Duration::from_secs(30);
// Counts active ordinary calls and callers queued behind the turn lock.
const ORDINARY_RPC_SLOTS: usize = 4;
// The Core capture may run for 45 seconds plus bounded teardown.
const CAPTURE_TIMEOUT: Duration = Duration::from_secs(52);

/// How often an idle connection is checked for loss. Without it a Panel
/// waiting on events would learn of a Gateway restart only at its next call.
const LIVENESS_TICK: Duration = Duration::from_secs(1);

/// Where the desktop Panel's calls go.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Target {
    Local(PathBuf),
    Remote(String),
    #[cfg(all(any(unix, windows), feature = "embedded-core"))]
    Bundled,
    Unavailable(&'static str),
}

impl Target {
    pub(crate) fn resolve(remote: Option<&str>, ipc: Option<OsString>) -> Target {
        if let Some(gateway) = remote {
            return Target::Remote(gateway.to_owned());
        }
        if !aleph_client::local_ipc::AVAILABLE {
            return Target::Unavailable("Desktop IPC is unavailable on this platform");
        }
        let Some(path) = ipc.map(PathBuf::from) else {
            #[cfg(all(any(unix, windows), feature = "embedded-core"))]
            return Target::Bundled;
            #[cfg(not(all(any(unix, windows), feature = "embedded-core")))]
            return Target::Unavailable("ALEPH_SHELL_PANEL_IPC is not set");
        };
        #[cfg(windows)]
        if aleph_client::local_ipc::windows::validate_endpoint(&path).is_err() {
            return Target::Unavailable("ALEPH_SHELL_PANEL_IPC must be a local named pipe");
        }
        #[cfg(unix)]
        if !path.is_absolute() || path.file_name().is_none() {
            return Target::Unavailable("ALEPH_SHELL_PANEL_IPC must be an absolute socket path");
        }
        Target::Local(path)
    }

    fn uses_desktop_ipc(&self) -> bool {
        match self {
            Self::Local(_) => true,
            #[cfg(all(any(unix, windows), feature = "embedded-core"))]
            Self::Bundled => aleph_client::local_ipc::AVAILABLE,
            Self::Remote(_) | Self::Unavailable(_) => false,
        }
    }
}

/// Serves the Panel's host functions while the surface lives.
pub(crate) struct Handle {
    shared: Arc<Shared>,
    runtime: Option<tokio::runtime::Runtime>,
}

// The single native surface lives on the platform thread. Its outer NSH
// event listener runs on the engine thread and only upgrades the live host.
static ACTIVE_HOST: Mutex<Weak<Shared>> = Mutex::new(Weak::new());

pub(crate) fn active_local_browser_origin() -> Option<String> {
    let shared = ACTIVE_HOST
        .lock()
        .expect("active Panel host lock")
        .upgrade()?;
    if !shared.target.uses_desktop_ipc() {
        return None;
    }
    let link = shared.link();
    link.local_browser_origin().map(str::to_owned)
}

#[derive(Default)]
pub(crate) struct AutostartTasks(std::cell::RefCell<Option<AutostartTask>>);

struct AutostartTask {
    active: std::rc::Weak<()>,
    _task: nsh_core::element::Spawned<()>,
}

struct Shared {
    host: HostChannel,
    target: Target,
    runtime: tokio::runtime::Handle,
    link: Mutex<Link>,
    voice_available: bool,
    playback_admission: Arc<crate::voice_playback::admission::Admission>,
    on_lost: Box<dyn Fn() + Send + Sync>,
    /// Generic calls take turns here. Capture controls must reach Core while
    /// the long capture RPC is in flight.
    turn: tokio::sync::Mutex<()>,
    voice_slots: VoiceSlots,
    ordinary_slots: Arc<Semaphore>,
    appearance_watch: std::sync::OnceLock<shared_ui_logic::prefs::store::Subscription>,
    artifact_binding: Uuid,
    autostart: crate::autostart::Reader,
    autostart_call: Mutex<Option<AutostartCall>>,
}

enum AdmittedRpc {
    Ordinary {
        permit: OwnedSemaphorePermit,
        attempt: u64,
    },
    Voice(voice::AdmittedVoice),
}

fn take_rpc_fields(mut data: Value) -> (String, Option<Value>) {
    let fields = data.as_object_mut().expect("admitted RPC envelope");
    let Some(Value::String(method)) = fields.remove("method") else {
        unreachable!("admitted RPC method");
    };
    let params = fields.remove("params").filter(|value| !value.is_null());
    (method, params)
}

struct Link {
    state: &'static str,
    subject: Option<String>,
    browser_origin: Option<String>,
    client: Option<Arc<AlephClient>>,
    live_events: bool,
    /// Bumped when ownership changes, so an older attempt's late outcome is ignored.
    attempt: u64,
    manually_disconnected: bool,
    closed: bool,
    capture: Option<CaptureOwner>,
    last_capture: u64,
    voice_binding: Option<Uuid>,
}

impl Link {
    fn local_browser_origin(&self) -> Option<&str> {
        self.browser_origin
            .as_deref()
            .filter(|_| !self.closed && self.client.is_some())
    }

    fn install_client(
        &mut self,
        client: Arc<AlephClient>,
        subject: Option<String>,
        voice_available: bool,
    ) {
        self.state = "connected";
        self.manually_disconnected = false;
        self.subject = subject;
        self.client = Some(client);
        self.voice_binding = voice_available.then(Uuid::new_v4);
        self.capture = None;
    }
}

impl Handle {
    pub(crate) fn start(
        host: HostChannel,
        target: Target,
        visible: bool,
        voice_available: bool,
        playback_admission: Arc<crate::voice_playback::admission::Admission>,
        on_lost: impl Fn() + Send + Sync + 'static,
    ) -> std::io::Result<Handle> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("aleph-panel-host")
            .enable_all()
            .build()?;
        let voice_available = voice_available && !matches!(target, Target::Remote(_));
        let state = match target {
            Target::Local(_) | Target::Remote(_) => "connecting",
            #[cfg(all(any(unix, windows), feature = "embedded-core"))]
            Target::Bundled => "connecting",
            Target::Unavailable(_) => "unavailable",
        };
        playback_admission.set_visible(visible);
        let shared = Arc::new(Shared {
            host,
            target,
            runtime: runtime.handle().clone(),
            link: Mutex::new(Link {
                state,
                subject: None,
                browser_origin: None,
                client: None,
                live_events: false,
                attempt: 0,
                manually_disconnected: false,
                closed: false,
                capture: None,
                voice_binding: None,
                last_capture: 0,
            }),
            voice_available,
            playback_admission,
            on_lost: Box::new(on_lost),
            turn: tokio::sync::Mutex::new(()),
            voice_slots: VoiceSlots::default(),
            ordinary_slots: Arc::new(Semaphore::new(ORDINARY_RPC_SLOTS)),
            appearance_watch: std::sync::OnceLock::new(),
            artifact_binding: Uuid::new_v4(),
            autostart: crate::autostart::Reader::new(None),
            autostart_call: Mutex::new(None),
        });
        artifact_save::bind(&shared);
        for &name in FUNCTIONS {
            let handler = Arc::downgrade(&shared);
            shared
                .host
                .handle(name, move |call| match handler.upgrade() {
                    Some(shared) => shared.dispatch(call),
                    None => call.reject("the Panel host has stopped"),
                });
        }
        shared.connect(None, None);
        Ok(Handle {
            shared,
            runtime: Some(runtime),
        })
    }
}

impl Handle {
    pub(crate) fn bind_unavailable_local_restart(&self) {
        self.shared.host.handle("aleph.localRestartStatus", |call| {
            if !call.data().is_null() {
                call.reject("Local restart status takes no parameters");
                return;
            }
            call.resolve(json!({ "available": false, "state": "idle" }));
        });
        self.shared.host.handle("aleph.localRestart", |call| {
            call.reject("This host does not own the local service");
        });
    }

    #[cfg(all(
        feature = "embedded-core",
        any(target_os = "linux", target_os = "macos")
    ))]
    pub(crate) fn bind_local_restart(&self, restart: Option<crate::local_restart::LocalRestart>) {
        let restart = restart.filter(|_| matches!(self.shared.target, Target::Bundled));
        let Some(restart) = restart else {
            self.bind_unavailable_local_restart();
            return;
        };
        let status = restart.clone();
        let status_host = Arc::downgrade(&self.shared);
        self.shared
            .host
            .handle("aleph.localRestartStatus", move |call| {
                let Some(shared) = status_host.upgrade() else {
                    call.reject("The Panel host has stopped");
                    return;
                };
                if shared.link().closed {
                    call.reject("The Panel host has stopped");
                    return;
                }
                if !call.data().is_null() {
                    call.reject("Local restart status takes no parameters");
                    return;
                }
                call.resolve(json!(status.status()));
            });
        let request = restart.clone();
        let request_host = Arc::downgrade(&self.shared);
        self.shared.host.handle("aleph.localRestart", move |call| {
            let Some(shared) = request_host.upgrade() else {
                call.reject("The Panel host has stopped");
                return;
            };
            if shared.link().closed {
                call.reject("The Panel host has stopped");
                return;
            }
            if !call.data().is_null() {
                call.reject("Local restart takes no parameters");
                return;
            }
            match request.request() {
                Ok(status) => call.resolve(json!(status)),
                Err(error) => call.reject(error),
            }
        });
        let mut changed = restart.subscribe();
        let mut phase = restart.service_phase();
        let host = Arc::downgrade(&self.shared);
        self.shared.runtime.spawn(async move {
            loop {
                let Some(shared) = host.upgrade() else { return };
                let _ = shared
                    .host
                    .send("aleph.localRestart.changed", json!(restart.status()));
                drop(shared);
                tokio::select! {
                    result = changed.changed() => if result.is_err() { return },
                    result = phase.changed() => if result.is_err() { return },
                }
            }
        });
    }

    pub(crate) fn bind_autostart(&self, emit: impl Fn(Value) + Send + Sync + 'static) {
        *ACTIVE_HOST.lock().expect("active Panel host lock") = Arc::downgrade(&self.shared);
        let emit = Arc::new(emit);
        for name in [AUTOSTART_STATUS, AUTOSTART_SET] {
            let shared = Arc::downgrade(&self.shared);
            let emit = emit.clone();
            self.shared.host.handle(name, move |mut call| {
                let Some(shared) = shared.upgrade() else {
                    call.reject("The Panel host has stopped");
                    return;
                };
                let enabled = if call.name() == AUTOSTART_SET {
                    let Ok(params) = serde_json::from_value::<SetAutostart>(call.take_data())
                    else {
                        call.reject("Expected one boolean enabled field");
                        return;
                    };
                    Some(params.enabled)
                } else {
                    if !call.data().is_null() {
                        call.reject("Launch at login status takes no parameters");
                        return;
                    }
                    None
                };
                let id = Uuid::new_v4();
                {
                    let mut slot = shared.autostart_call.lock().expect("autostart call lock");
                    if slot.is_some() {
                        call.resolve(json!(AutostartStatus::Failed {}));
                        return;
                    }
                    *slot = Some(AutostartCall { id, enabled, call });
                }
                emit(json!(id));
            });
        }
    }

    pub(crate) fn set_visible(&self, visible: bool) {
        let cancel = {
            let mut link = self.shared.link();
            if link.closed || !self.shared.playback_admission.set_visible(visible) {
                return;
            }
            self.shared.publish_visibility(visible);
            if visible {
                None
            } else {
                link.capture
                    .and_then(|capture| link.start_capture_cleanup(capture))
            }
        };
        if let Some(cleanup) = cancel {
            let shared = self.shared.clone();
            self.shared.runtime.spawn(async move {
                shared.clean_capture(cleanup).await;
            });
        }
    }
}

impl AutostartTasks {
    pub(crate) fn apply(&self, id: Uuid) {
        let shared = ACTIVE_HOST
            .lock()
            .expect("active Panel host lock")
            .upgrade();
        let Some(shared) = shared else { return };
        let pending = {
            let mut slot = shared.autostart_call.lock().expect("autostart call lock");
            if !slot.as_ref().is_some_and(|pending| pending.id == id) {
                return;
            }
            slot.take()
        };
        let Some(AutostartCall { enabled, call, .. }) = pending else {
            return;
        };
        let mut task = self.0.borrow_mut();
        if task
            .as_ref()
            .is_some_and(|task| task.active.strong_count() != 0)
        {
            call.resolve(json!(AutostartStatus::Failed {}));
            return;
        }
        // The outer app owns the login item and the engine task. Dropping
        // the task before the reply would cancel the NSH future.
        let autostart = shared.autostart.clone();
        let active = std::rc::Rc::new(());
        *task = Some(AutostartTask {
            active: std::rc::Rc::downgrade(&active),
            _task: nsh_core::element::spawn(async move {
                let _active = active;
                let status = match enabled {
                    Some(enabled) => autostart.set(enabled).await,
                    None => autostart.query().await,
                };
                call.resolve(json!(status));
            }),
        });
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        {
            let mut host = ACTIVE_HOST.lock().expect("active Panel host lock");
            if host.ptr_eq(&Arc::downgrade(&self.shared)) {
                *host = Weak::new();
            }
        }
        {
            let mut link = self.shared.link();
            link.closed = true;
            self.shared.playback_admission.disconnected();
            if let Some(client) = link.client.take() {
                client.retire_panel_connection();
            }
        }
        for name in FUNCTIONS.iter().copied().chain([
            AUTOSTART_STATUS,
            AUTOSTART_SET,
            "aleph.localRestartStatus",
            "aleph.localRestart",
        ]) {
            self.shared.host.remove_handler(name);
        }
        if let Some(pending) = self
            .shared
            .autostart_call
            .lock()
            .expect("autostart call lock")
            .take()
        {
            pending.call.reject("The Panel host has stopped");
        }
        // The surface drops on the UI thread: stop without waiting. In-flight
        // calls are cancelled, which drops their clones of the client.
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

impl Shared {
    fn link(&self) -> MutexGuard<'_, Link> {
        self.link
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    fn dispatch(self: Arc<Self>, mut call: HostCall) {
        match call.name() {
            appearance::METHOD => appearance::dispatch(&self, call),
            artifact_save::BINDING_METHOD => {
                call.resolve(json!(self.artifact_binding.to_string()));
            }
            VOICE_AVAILABILITY => {
                // Order the new subscriber's snapshot with live visibility edges.
                {
                    let link = self.link();
                    if !link.closed {
                        self.publish_visibility(self.playback_admission.visibility().0);
                    }
                }
                call.resolve(json!({
                    "capture": self.voice_available,
                    "playback": self.voice_available,
                    "capture_transport": "desktop",
                }));
            }
            layout_storage::READ | layout_storage::WRITE => {
                layout_storage::dispatch(&self.runtime, call)
            }
            "aleph.connection" => {
                let state = self.connection();
                call.resolve(state);
            }
            "aleph.disconnect" => {
                if !call.data().is_null() {
                    call.reject("Disconnect takes no parameters");
                    return;
                }
                self.disconnect();
                call.resolve(Value::Null);
            }
            "aleph.connect" => {
                if !matches!(self.target, Target::Remote(_)) {
                    self.connect(None, None);
                    call.resolve(Value::Null);
                    return;
                }
                let pairing = serde_json::from_value::<Option<remote::Pairing>>(call.take_data())
                    .map_err(|_| "Invalid connection credential")
                    .and_then(|pairing| pairing.map(remote::Pairing::credential).transpose());
                match pairing {
                    Ok(credential) => self.connect(credential, Some(call)),
                    Err(message) => call.resolve(error_reply(-32602, message)),
                }
            }
            "aleph.pair" => {
                if !matches!(self.target, Target::Remote(_)) {
                    call.resolve(error_reply(
                        PANEL_HOST_UNAVAILABLE,
                        "Desktop IPC is authenticated by the operating system",
                    ));
                    return;
                }
                let pairing = serde_json::from_value::<remote::Pairing>(call.take_data())
                    .map_err(|_| "Invalid pairing request")
                    .and_then(remote::Pairing::credential);
                match pairing {
                    Ok(credential) => self.connect(Some(credential), Some(call)),
                    Err(message) => call.resolve(error_reply(-32602, message)),
                }
            }
            "aleph.rpc" => {
                let data = call.take_data();
                self.start_rpc(data, move |reply| call.resolve(reply));
            }
            other => {
                let message = format!("no host function {other}");
                call.reject(message);
            }
        }
    }

    fn connection(&self) -> Value {
        let link = self.link();
        let mut state = connection_state(link.state, link.subject.as_deref());
        state["durable_layout_storage"] = json!(true);
        if !link.closed && link.client.is_some() {
            state["can_disconnect"] = json!(true);
            state["live_events"] = json!(link.live_events);
        }
        if self.target.uses_desktop_ipc() {
            state["native_browser_workspace"] = json!(true);
            if link
                .client
                .as_ref()
                .is_some_and(|client| client.hello_workspace_tray())
            {
                state["workspace_tray"] = json!(true);
            }
        }
        if let Target::Remote(gateway) = &self.target {
            state["endpoint"] = json!(gateway);
            state["pairing"] = json!(link.state == "disconnected" && !link.manually_disconnected);
            state["token_authorization"] = json!(true);
            if let Ok(mut url) = url::Url::parse(gateway) {
                let scheme = match url.scheme() {
                    "ws" => Some("http"),
                    "wss" => Some("https"),
                    _ => None,
                };
                if scheme.is_some_and(|scheme| url.set_scheme(scheme).is_ok()) {
                    state["browser_origin"] = json!(url.origin().ascii_serialization());
                }
            }
        }
        if let Some(origin) = link.local_browser_origin() {
            state["browser_origin"] = json!(origin);
        }
        if let Some(binding) = link.voice_binding {
            state["voice_binding"] = json!(binding);
        }
        state
    }

    fn publish_visibility(&self, visible: bool) {
        let _ = self
            .host
            .send(VOICE_VISIBILITY, json!({ "visible": visible }));
    }

    fn publish(&self) {
        let _ = self.host.send("aleph.connection", self.connection());
    }

    fn disconnect(&self) {
        let client = {
            let mut link = self.link();
            if link.closed || !matches!(link.state, "connected" | "connecting") {
                return;
            }
            link.attempt += 1;
            link.state = "disconnected";
            link.manually_disconnected = true;
            link.subject = None;
            link.capture = None;
            link.voice_binding = None;
            let client = link.client.take();
            // Order playback teardown with installation of the next client.
            self.playback_admission.disconnected();
            (self.on_lost)();
            client
        };
        if let Some(client) = client {
            client.retire_panel_connection();
        }
        self.publish();
    }

    fn connect(self: &Arc<Self>, credential: Option<remote::Credential>, reply: Option<HostCall>) {
        if matches!(self.target, Target::Unavailable(_)) {
            self.publish();
            return;
        }
        let attempt = {
            let mut link = self.link();
            let pending = link.state == "connecting" && link.attempt > 0;
            if link.closed || pending || link.state == "connected" {
                drop(link);
                if let Some(reply) = reply {
                    reply.resolve(error_reply(
                        PANEL_HOST_UNAVAILABLE,
                        "Connection is already active",
                    ));
                }
                return;
            }
            link.attempt += 1;
            link.state = "connecting";
            link.subject = None;
            link.client = None;
            link.attempt
        };
        // Keep the pairing form mounted while its request is pending so that
        // a rejected credential can be reported in the same form.
        if reply.is_none() {
            self.publish();
        }
        let shared = self.clone();
        self.runtime.spawn(async move {
            let outcome = shared.open(credential).await;
            let live_events = match &outcome {
                // The first explicit filter replaces the remote connection's receive-all default.
                Ok((client, ..)) if matches!(shared.target, Target::Remote(_)) => client
                    .call::<_, aleph_protocol::SubscriptionList>(
                        "events.subscribe",
                        Some(json!({"topics": ["*"]})),
                    )
                    .await
                    .is_ok_and(|list| list.subscribed.iter().any(|topic| topic == "*")),
                Ok((client, ..)) => client.hello_live_events(),
                Err(_) => false,
            };
            let mut link = shared.link();
            if link.closed || link.attempt != attempt {
                drop(link);
                if let Some(reply) = reply {
                    reply.resolve(error_reply(
                        PANEL_HOST_UNAVAILABLE,
                        "The Panel connection changed while connecting",
                    ));
                }
                return;
            }
            let answer = match outcome {
                Ok((client, events, subject, issued_device, browser_origin)) => {
                    let topics = client.take_topic_events();
                    link.live_events = live_events && topics.is_some();
                    let client = Arc::new(client);
                    link.install_client(client.clone(), subject, shared.voice_available);
                    link.browser_origin = browser_origin;
                    shared.playback_admission.connected(attempt, client.clone());
                    shared.runtime.spawn(forward_events(
                        Arc::downgrade(&shared),
                        Arc::downgrade(&client),
                        attempt,
                        events,
                        topics,
                    ));
                    let result = issued_device.map_or(Value::Null, |device| {
                        json!({
                            "device_id": device.device_id,
                            "device_token": device.device_token,
                        })
                    });
                    json!({ "result": result })
                }
                Err((code, message)) => {
                    eprintln!("NSH TSX Panel connection failed: {message}");
                    link.state = "disconnected";
                    error_reply(code, &message)
                }
            };
            drop(link);
            if let Some(reply) = reply {
                reply.resolve(answer);
            }
            shared.publish();
        });
    }

    async fn open(
        &self,
        credential: Option<remote::Credential>,
    ) -> Result<
        (
            AlephClient,
            mpsc::Receiver<StreamEvent>,
            Option<String>,
            Option<remote::IssuedDevice>,
            Option<String>,
        ),
        (i32, String),
    > {
        let endpoint = match &self.target {
            Target::Remote(gateway) => {
                return remote::connect(gateway, credential)
                    .await
                    .map(|connection| {
                        (
                            connection.client,
                            connection.events,
                            connection.subject,
                            connection.issued_device,
                            None,
                        )
                    })
                    .map_err(|error| (error.code, error.message.to_owned()));
            }
            Target::Local(path) => path.clone(),
            #[cfg(all(any(unix, windows), feature = "embedded-core"))]
            Target::Bundled => {
                let desktop = aleph_desktop_host::local_server::bundled_desktop()
                    .await
                    .map_err(|error| (PANEL_HOST_UNAVAILABLE, error))?;
                let (client, events) = desktop
                    .connect(&hello())
                    .await
                    .map_err(|error| (PANEL_HOST_UNAVAILABLE, error))?;
                let origin = desktop.network_url().and_then(bundled_browser_origin);
                let subject = client.hello_subject();
                return Ok((client, events, subject, None, origin));
            }
            Target::Unavailable(reason) => {
                return Err((PANEL_HOST_UNAVAILABLE, (*reason).to_owned()));
            }
        };
        let (client, events) = AlephClient::connect_local(&endpoint, &hello())
            .await
            .map_err(|error| (PANEL_HOST_UNAVAILABLE, error.to_string()))?;
        let subject = client.hello_subject();
        Ok((client, events, subject, None, None))
    }

    /// The client is gone: report `disconnected` once (unless a newer
    /// connection has replaced it).
    fn lost(&self, client: &Arc<AlephClient>) {
        let mut link = self.link();
        let current = link
            .client
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, client));
        if !current || link.closed {
            return;
        }
        // Invalidate ingress synchronously and enqueue teardown before a
        // newer connection can take ownership.
        self.playback_admission.disconnected();
        link.client = None;
        link.capture = None;
        link.voice_binding = None;
        link.state = "disconnected";
        (self.on_lost)();
        drop(link);
        self.publish();
    }

    fn start_rpc(self: Arc<Self>, data: Value, resolve: impl FnOnce(Value) + Send + 'static) {
        let admission = match self.admit_rpc(&data) {
            Ok(admission) => admission,
            Err(reply) => return resolve(reply),
        };
        // The bridge envelope can contain ignored fields. Keep only the
        // wire-sized method/params and the permit in the spawned task.
        let (method, params) = take_rpc_fields(data);
        let runtime = self.runtime.clone();
        runtime.spawn(async move {
            resolve(self.dispatch_rpc(&method, params.as_ref(), admission).await)
        });
    }

    fn admit_rpc(&self, data: &Value) -> Result<AdmittedRpc, Value> {
        let method = data
            .get("method")
            .and_then(Value::as_str)
            .ok_or_else(|| error_reply(-32602, "aleph.rpc needs { method, params }"))?;
        let binding = data.get("voice_binding");
        let params = data.get("params").filter(|value| !value.is_null());
        if method.starts_with("voice.turn.")
            || (matches!(method, "chat.send" | "chat.abort") && binding.is_some())
        {
            if !self.voice_available {
                return Err(error_reply(
                    PANEL_HOST_UNAVAILABLE,
                    "native voice is unavailable",
                ));
            }
            return self
                .admit_voice_rpc(method, params, binding)
                .map(AdmittedRpc::Voice);
        }
        let permit = self
            .ordinary_slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| error_reply(PANEL_HOST_UNAVAILABLE, "the ordinary RPC queue is full"))?;
        if !AlephClient::panel_rpc_request_fits(method, params) {
            return Err(error_reply(
                PANEL_HOST_UNAVAILABLE,
                "ordinary RPC exceeds its wire budget",
            ));
        }
        let attempt = self.link().attempt;
        Ok(AdmittedRpc::Ordinary { permit, attempt })
    }

    #[cfg(test)]
    async fn rpc(&self, data: Value) -> Value {
        match self.admit_rpc(&data) {
            Ok(admission) => {
                let (method, params) = take_rpc_fields(data);
                self.dispatch_rpc(&method, params.as_ref(), admission).await
            }
            Err(reply) => reply,
        }
    }

    async fn dispatch_rpc(
        &self,
        method: &str,
        params: Option<&Value>,
        admission: AdmittedRpc,
    ) -> Value {
        let (permit, attempt) = match admission {
            AdmittedRpc::Voice(voice) => return self.voice_rpc(method, params, voice).await,
            AdmittedRpc::Ordinary { permit, attempt } => (permit, attempt),
        };
        let _permit = permit;
        // Only these two audited Panel reads may overlap ordinary calls and
        // each other. They still use the same queue budget and connection fence.
        let _turn = if matches!(
            method,
            "extensions.installed" | "mcp_config.provider_status"
        ) {
            None
        } else {
            Some(self.turn.lock().await)
        };
        let client = {
            let link = self.link();
            if link.closed || link.state != "connected" || link.attempt != attempt {
                return error_reply(
                    PANEL_HOST_UNAVAILABLE,
                    "the Gateway connection changed before dispatch",
                );
            }
            let Some(client) = link.client.clone() else {
                return error_reply(PANEL_HOST_UNAVAILABLE, "the Gateway is not connected");
            };
            client
        };
        let result = client
            .call_with_timeout::<_, Value>(method, params, CALL_TIMEOUT)
            .await;
        if !client.is_connected() {
            self.lost(&client);
        }
        if self.link().attempt != attempt {
            return error_reply(
                PANEL_HOST_UNAVAILABLE,
                "The Panel connection changed; a dispatched request may still have completed",
            );
        }
        rpc_reply(result)
    }
}

/// Forwards one connection's live events to the Panel until the connection
/// is replaced, lost, or the host stops. Holds only weak references, so it
/// never keeps a dropped client (and with it the event channels) alive.
async fn forward_events(
    shared: Weak<Shared>,
    client: Weak<AlephClient>,
    attempt: u64,
    mut stream: mpsc::Receiver<StreamEvent>,
    mut topics: Option<mpsc::Receiver<TopicEvent>>,
) {
    let mut reported_drops = 0;
    let mut ticks = tokio::time::interval(LIVENESS_TICK);
    loop {
        let event = tokio::select! {
            Some(event) = stream.recv() => stream_event_payload(&event),
            Some(event) = next_topic(&mut topics) => Some(topic_event_payload(event)),
            _ = ticks.tick() => None,
        };
        let (Some(shared), Some(client)) = (shared.upgrade(), client.upgrade()) else {
            return;
        };
        {
            let link = shared.link();
            if link.closed || link.attempt != attempt || link.client.is_none() {
                return;
            }
            // Keep event publication ordered with retirement of the owning client.
            let drops = client.stream_continuity().dropped_events;
            if drops > reported_drops {
                reported_drops = drops;
                let stale = json!({ "topic": "connection.stale", "data": { "dropped": drops } });
                let _ = shared.host.send("aleph.event", stale);
            }
            if let Some(event) = event {
                let _ = shared.host.send("aleph.event", event);
            }
        }
        if !client.is_connected() {
            shared.lost(&client);
            return;
        }
    }
}

async fn next_topic(topics: &mut Option<mpsc::Receiver<TopicEvent>>) -> Option<TopicEvent> {
    match topics {
        Some(topics) => topics.recv().await,
        None => std::future::pending().await,
    }
}

/// `{ topic, data }` for a stream event: the topic is its wire method
/// (`stream.<type>`) and the data its wire params, including `type`.
fn stream_event_payload(event: &StreamEvent) -> Option<Value> {
    let data = serde_json::to_value(event).ok()?;
    let topic = format!("stream.{}", data.get("type")?.as_str()?);
    Some(json!({ "topic": topic, "data": data }))
}

fn topic_event_payload(event: TopicEvent) -> Value {
    json!({ "topic": event.topic, "data": event.data })
}

#[cfg(all(any(unix, windows), feature = "embedded-core"))]
fn bundled_browser_origin(value: &str) -> Option<String> {
    let mut url = url::Url::parse(value).ok()?;
    let scheme = match url.scheme() {
        "http" | "ws" => "http",
        "https" | "wss" => "https",
        _ => return None,
    };
    url.set_scheme(scheme).ok()?;
    Some(url.origin().ascii_serialization())
}

pub(crate) fn hello() -> HelloParams {
    HelloParams {
        protocol: ProtocolVersion { major: 1, minor: 0 },
        client: ClientHello {
            name: "aleph-panel".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            platform: std::env::consts::OS.into(),
            ui_runtime: "nsh".into(),
        },
        features: vec![
            Feature::LiveEvents,
            Feature::ChatTranscript,
            Feature::WorkspaceTray,
        ],
    }
}

fn connection_state(state: &str, subject: Option<&str>) -> Value {
    json!({ "state": state, "endpoint": ENDPOINT, "subject": subject, "pairing": false })
}

fn error_reply(code: i32, message: &str) -> Value {
    json!({ "error": { "code": code, "message": message } })
}

/// A Gateway error keeps its code; a transport failure is the host's own
/// `PANEL_HOST_UNAVAILABLE`, as on the Web.
fn rpc_reply(result: CliResult<Value>) -> Value {
    match result {
        Ok(result) => json!({ "result": result }),
        Err(CliError::Rpc {
            code,
            message,
            data,
        }) => {
            let mut reply = error_reply(code, &message);
            if let Some(data) = data {
                reply["error"]["data"] = data;
            }
            reply
        }
        Err(other) => error_reply(PANEL_HOST_UNAVAILABLE, &other.to_string()),
    }
}

#[cfg(test)]
mod voice_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(all(any(unix, windows), feature = "embedded-core"))]
    #[test]
    fn bundled_browser_origin_uses_the_discovered_scheme_and_port() {
        assert_eq!(
            bundled_browser_origin("ws://127.0.0.1:52119/ws").as_deref(),
            Some("http://127.0.0.1:52119"),
        );
        assert_eq!(
            bundled_browser_origin("wss://[::1]:52119/ws").as_deref(),
            Some("https://[::1]:52119"),
        );
        assert_eq!(bundled_browser_origin("file:///tmp/panel"), None);
    }

    #[test]
    fn rpc_handler_maps_client_error_to_error_reply() {
        assert_eq!(
            rpc_reply(Ok(json!({ "status": "healthy" }))),
            json!({ "result": { "status": "healthy" } })
        );
        assert_eq!(rpc_reply(Ok(Value::Null)), json!({ "result": null }));
        assert_eq!(
            rpc_reply(Err(CliError::Rpc {
                data: None,
                code: -32601,
                message: "method unavailable".into(),
            })),
            json!({ "error": { "code": -32601, "message": "method unavailable" } })
        );
        let lost = rpc_reply(Err(CliError::Disconnected(
            "Connection closed by peer".into(),
        )));
        assert_eq!(lost["error"]["code"], json!(PANEL_HOST_UNAVAILABLE));
    }

    /// The Panel sees the same `{ topic, data }` for a stream frame as the
    /// Web host builds from the wire: topic `stream.<type>`, data the params.
    #[test]
    fn live_events_reach_the_panel_as_topic_and_wire_params() {
        let chunk: StreamEvent = serde_json::from_value(json!({
            "type": "run_accepted", "run_id": "r-1", "session_key": "k", "accepted_at": "t"
        }))
        .unwrap();
        assert_eq!(
            stream_event_payload(&chunk).unwrap(),
            json!({ "topic": "stream.run_accepted", "data": {
                "type": "run_accepted", "run_id": "r-1", "session_key": "k", "accepted_at": "t"
            } })
        );
        let session: StreamEvent = serde_json::from_value(json!({
            "type": "session_updated", "session_key": "k"
        }))
        .unwrap();
        assert_eq!(
            stream_event_payload(&session).unwrap(),
            json!({ "topic": "stream.session_updated", "data": {
                "type": "session_updated", "session_key": "k"
            } })
        );
        let warning = TopicEvent {
            topic: "connection.warning".into(),
            data: json!({ "reason": "events_overflow" }),
        };
        assert_eq!(
            topic_event_payload(warning),
            json!({ "topic": "connection.warning", "data": { "reason": "events_overflow" } })
        );
        assert!(hello().features.contains(&Feature::LiveEvents));
    }

    #[test]
    fn rich_tools_use_the_same_typed_notification_as_text() {
        let offered = serde_json::to_value(hello()).unwrap();
        assert!(offered["features"]
            .as_array()
            .unwrap()
            .contains(&json!("chat_transcript")));
        let payload = json!({
            "type": "chat_tool", "run_id": "r-1", "seq": 2,
            "tool_call_id": "call-1", "change": {"kind": "working"}
        });
        let event: StreamEvent = serde_json::from_value(payload.clone()).unwrap();
        assert_eq!(
            stream_event_payload(&event).unwrap(),
            json!({
                "topic": "stream.chat_tool", "data": payload
            })
        );
    }

    #[test]
    fn remote_target_takes_precedence_over_any_local_override() {
        let socket = std::env::temp_dir().join("aleph.sock");
        let remote = "wss://gw.example/ws";
        let remote_target = Target::resolve(Some(remote), Some(socket.clone().into()));
        assert_eq!(remote_target, Target::Remote(remote.into()));
        assert!(!remote_target.uses_desktop_ipc());
        #[cfg(all(unix, feature = "embedded-core"))]
        {
            let bundled = Target::resolve(None, None);
            assert_eq!(bundled, Target::Bundled);
            assert!(bundled.uses_desktop_ipc());
        }
        #[cfg(not(all(unix, feature = "embedded-core")))]
        assert!(matches!(
            Target::resolve(None, None),
            Target::Unavailable(_)
        ));
        assert!(matches!(
            Target::resolve(None, Some("aleph.sock".into())),
            Target::Unavailable(_)
        ));
        if cfg!(unix) {
            assert_eq!(
                Target::resolve(None, Some(socket.clone().into())),
                Target::Local(socket)
            );
        }

        let host = HostChannel::default();
        let handle = Handle::start(
            host,
            Target::Unavailable("test transport is disabled"),
            true,
            true,
            Arc::default(),
            || {},
        )
        .unwrap();
        assert_eq!(
            handle.shared.connection(),
            json!({
                "state": "unavailable",
                "endpoint": "desktop-ipc",
                "subject": null,
                "pairing": false,
                "durable_layout_storage": true,
            })
        );
    }

    #[test]
    fn a_host_without_native_voice_still_admits_plain_chat() {
        let handle = Handle::start(
            HostChannel::default(),
            Target::Unavailable("test transport is disabled"),
            true,
            false,
            Arc::default(),
            || {},
        )
        .unwrap();
        let host = &handle.shared;
        assert!(matches!(
            host.admit_rpc(&json!({ "method": "chat.send" })),
            Ok(AdmittedRpc::Ordinary { .. })
        ));
        let voice = host.admit_rpc(&json!({ "method": "voice.turn.capture" }));
        assert!(
            matches!(voice, Err(reply) if reply["error"]["message"] == "native voice is unavailable")
        );
    }

    #[test]
    fn ordinary_calls_are_rejected_after_gateway_generation_changes() {
        let handle = Handle::start(
            HostChannel::default(),
            Target::Unavailable("test transport is disabled"),
            true,
            true,
            Arc::default(),
            || {},
        )
        .unwrap();
        let host = &handle.shared;
        for method in [
            "config.patch",
            "extensions.installed",
            "mcp_config.provider_status",
        ] {
            let admission = host.admit_rpc(&json!({ "method": method })).unwrap();
            {
                let mut link = host.link();
                link.attempt += 1;
                link.state = "connected";
            }
            let reply = host
                .runtime
                .block_on(host.dispatch_rpc(method, None, admission));
            assert_eq!(reply["error"]["code"], json!(PANEL_HOST_UNAVAILABLE));
            assert_eq!(
                reply["error"]["message"],
                json!("the Gateway connection changed before dispatch")
            );
        }
    }

    #[test]
    fn rpc_without_a_connection_is_host_unavailable() {
        let handle = Handle::start(
            HostChannel::default(),
            Target::Unavailable("test transport is disabled"),
            true,
            true,
            Arc::default(),
            || {},
        )
        .unwrap();
        let reply = handle
            .shared
            .runtime
            .block_on(handle.shared.rpc(json!({ "method": "health" })));
        assert_eq!(reply["error"]["code"], json!(PANEL_HOST_UNAVAILABLE));
        let malformed = handle.shared.runtime.block_on(handle.shared.rpc(json!({})));
        assert_eq!(malformed["error"]["code"], json!(-32602));
    }
}
