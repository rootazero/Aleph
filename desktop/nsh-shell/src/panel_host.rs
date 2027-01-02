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
//! - `aleph.autostart.status` and `aleph.autostart.set` return `AutostartStatus` for this app's login item.
//! - `aleph.localRestartStatus` and `aleph.localRestart` take null arguments;
//!   `aleph.localRestart.changed` carries the same native restart status.
//! - `aleph.updateStatus(null)`, `aleph.updateInstall({revision})` and
//!   `aleph.update.changed` carry the local app's update status.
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
use tokio::sync::{mpsc, watch, OwnedSemaphorePermit, Semaphore};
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
const UPDATE_STATUS: &str = "aleph.updateStatus";
const UPDATE_INSTALL: &str = "aleph.updateInstall";
const AUTOSTART_STATUS: &str = "aleph.autostart.status";
const AUTOSTART_SET: &str = "aleph.autostart.set";
const FUNCTIONS: &[&str] = &[
    appearance::METHOD,
    "aleph.rpc",
    "aleph.pair",
    "aleph.connect",
    "aleph.disconnect",
    "aleph.connection",
    "aleph.shellEnrollment",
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
    transport_interrupted: bool,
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
        self.transport_interrupted = false;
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
                transport_interrupted: false,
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

#[derive(Clone)]
pub(crate) struct UpdateBridge {
    status: watch::Receiver<Value>,
    requests: mpsc::Sender<UpdateRequest>,
}

impl UpdateBridge {
    pub(crate) fn channel() -> (Self, watch::Sender<Value>, mpsc::Receiver<UpdateRequest>) {
        let (publish, status) = watch::channel(crate::update::offer::Offers::default().status());
        let (requests, commands) = mpsc::channel(1);
        (Self { status, requests }, publish, commands)
    }
}

pub(crate) struct UpdateRequest {
    revision: u32,
    host: Weak<Shared>,
    call: HostCall,
}

impl UpdateRequest {
    pub(crate) fn apply(self, install: impl FnOnce(u32) -> Option<Value>) {
        if self.call.sender().is_closed()
            || !self.host.upgrade().is_some_and(|host| !host.link().closed)
        {
            self.call.reject("The Panel host has stopped");
        } else if let Some(status) = install(self.revision) {
            self.call.resolve(status);
        } else {
            self.call.reject("The update offer is no longer available");
        }
    }
}

impl Handle {
    pub(crate) fn bind_updates(&self, bridge: Option<UpdateBridge>) {
        let status = bridge.as_ref().map(|bridge| bridge.status.clone());
        let host = Arc::downgrade(&self.shared);
        self.shared.host.handle(UPDATE_STATUS, move |call| {
            if !host.upgrade().is_some_and(|host| !host.link().closed) {
                call.reject("The Panel host has stopped");
            } else if !call.data().is_null() {
                call.reject("Update status takes no parameters");
            } else {
                call.resolve(match &status {
                    Some(status) => status.borrow().clone(),
                    None => crate::update::offer::Offers::default().status(),
                });
            }
        });
        let Some(UpdateBridge {
            mut status,
            requests,
        }) = bridge
        else {
            self.shared
                .host
                .handle(UPDATE_INSTALL, |call| call.reject("No desktop updater"));
            return;
        };
        let host = Arc::downgrade(&self.shared);
        self.shared.host.handle(UPDATE_INSTALL, move |call| {
            let Some(revision) = call
                .data()
                .as_object()
                .filter(|data| data.len() == 1)
                .and_then(|data| data.get("revision")?.as_u64())
                .and_then(|value| u32::try_from(value).ok())
            else {
                return call.reject("Expected an update revision");
            };
            if call.is_post() {
                return;
            }
            if let Err(error) = requests.try_send(UpdateRequest {
                revision,
                host: host.clone(),
                call,
            }) {
                error
                    .into_inner()
                    .call
                    .reject("The desktop updater is unavailable or busy");
            }
        });
        let host = Arc::downgrade(&self.shared);
        self.shared.runtime.spawn(async move {
            while status.changed().await.is_ok() {
                let Some(host) = host.upgrade() else { return };
                let value = status.borrow_and_update().clone();
                let _ = host.host.send("aleph.update.changed", value);
            }
        });
    }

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
            UPDATE_STATUS,
            UPDATE_INSTALL,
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
            "aleph.shellEnrollment" => {
                if call.data().is_null()
                    && self.target.uses_desktop_ipc()
                    && !self.link().closed
                    && crate::shell_operator::request_enrollment()
                {
                    call.resolve(json!({"opened":true}));
                } else {
                    call.reject("Local enrollment unavailable");
                }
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
        if link.transport_interrupted {
            state["transportInterrupted"] = json!(true);
        }
        if !link.closed && link.client.is_some() {
            state["can_disconnect"] = json!(true);
            state["live_events"] = json!(link.live_events);
            if link.state == "connected" {
                if let Some(client) = &link.client {
                    // Older Gateways and shared-token sessions have no workspace grant.
                    if let Some(granted) = client
                        .hello_workspace_v1()
                        .or_else(|| matches!(self.target, Target::Remote(_)).then_some(false))
                    {
                        state["workspace_v1"] = json!(granted);
                        state["workspace_apps_v1"] =
                            json!(link.live_events && granted && client.hello_workspace_apps_v1());
                        if self.target.uses_desktop_ipc() {
                            state["workspace_design_review_v1"] = json!(
                                link.live_events
                                    && granted
                                    && client.hello_workspace_design_review_v1()
                            );
                        }
                        let selection = client.hello_workspace_selection_v3();
                        let enabled = link.live_events && granted && selection.granted();
                        state["workspace_selection_v3"] = json!(enabled);
                        state["workspace_selection_v3_paragraph"] =
                            json!(enabled && selection.paragraph);
                        state["workspace_selection_v3_time"] = json!(enabled && selection.time);
                        state["workspace_selection_v2"] = json!(
                            link.live_events && granted && client.hello_workspace_selection_v2()
                        );
                        state["workspace_selection_v4"] = json!(
                            link.live_events && granted && client.hello_workspace_selection_v4()
                        );
                    }
                }
            }
        }
        if self.target.uses_desktop_ipc() {
            state["native_browser_workspace"] = json!(true);
            state["shell_enrollment"] = json!(true);
            if link
                .client
                .as_ref()
                .is_some_and(|client| client.hello_first_ai_required())
            {
                state["first_ai_required"] = json!(true);
            }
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
            if link.closed
                || (!link.transport_interrupted
                    && !matches!(link.state, "connected" | "connecting"))
            {
                return;
            }
            link.attempt += 1;
            link.state = "disconnected";
            link.manually_disconnected = true;
            link.transport_interrupted = false;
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
        let (attempt, was_interrupted) = {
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
            let was_interrupted = std::mem::take(&mut link.transport_interrupted);
            link.subject = None;
            link.client = None;
            (link.attempt, was_interrupted)
        };
        // Keep the pairing form mounted while its request is pending so that
        // a rejected credential can be reported in the same form.
        if reply.is_none() || was_interrupted {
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
        link.transport_interrupted = client.transport_interrupted()
            && link
                .subject
                .as_deref()
                .is_some_and(|subject| !subject.trim().is_empty());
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
        let timeout = match method {
            "wizard.connectFirstAI" | "providers.oauthLogin" => Duration::from_secs(85),
            _ => CALL_TIMEOUT,
        };
        let result = client
            .call_with_timeout::<_, Value>(method, params, timeout)
            .await;
        if method == "wizard.connectFirstAI"
            && result
                .as_ref()
                .is_ok_and(|reply| reply["status"] == "Connected")
        {
            client.finish_first_ai();
        }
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
            Feature::DesktopLongHistory,
            Feature::WorkspaceV1,
            Feature::WorkspaceSheetV1,
            Feature::WorkspaceDesignV1,
            Feature::WorkspaceDesignReviewV1,
            Feature::WorkspaceDocumentV1,
            Feature::WorkspaceCatalogV1,
            Feature::WorkspaceCatalogV2,
            Feature::WorkspaceSelectionV2,
            Feature::WorkspaceSelectionV3,
            Feature::WorkspaceSelectionV4,
            Feature::WorkspaceAppsV1,
            Feature::WorkspaceTradeV1,
            Feature::WorkspaceTradeTimeV1,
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

    use nsh_core::prelude::{
        component, host_call, host_post, on_host_event, spawn, view, IntoElement,
    };

    #[component]
    fn UpdateProbe() -> impl IntoElement {
        on_host_event("aleph.event", |value: &Value| {
            if value["topic"] == "workbench.changed" {
                host_post("test.result", json!({"changed": value}));
            }
        });
        on_host_event("aleph.update.changed", |value: &Value| {
            host_post("test.result", json!({"event": value}));
        });
        on_host_event("test.request", |value: &Value| {
            let request = value.clone();
            spawn(async move {
                let result = host_call(request[0].as_str().unwrap(), request[1].clone()).await;
                host_post("test.result", result.unwrap_or(json!("rejected")));
            });
        });
        view()
    }

    struct NoWindow;
    impl nsh_engine::MountSink for NoWindow {
        fn submit(&self, _: nsh_core::MountBatch) {}
    }

    fn start_update_probe(
        target: Target,
        bridge: Option<UpdateBridge>,
    ) -> (Handle, nsh_engine::Engine, std::sync::mpsc::Receiver<Value>) {
        let channel = HostChannel::default();
        let host =
            Handle::start(channel.clone(), target, true, false, Arc::default(), || {}).unwrap();
        host.bind_updates(bridge);
        let (tx, rx) = std::sync::mpsc::channel();
        channel.handle("test.result", move |call| {
            let _ = tx.send(call.data().clone());
        });
        let root = nsh_core::element::Root::of::<UpdateProbe>().capabilities_json(
            r#"{"host":["aleph.updateStatus","aleph.updateInstall","aleph.pair","aleph.connect","aleph.disconnect","aleph.connection","aleph.rpc","test.result"]}"#,
        );
        let config = nsh_engine::EngineConfig {
            host: channel,
            ..nsh_engine::EngineConfig::new(nsh_engine::App::Rust(root))
        };
        let engine =
            nsh_engine::Engine::start(config, || nsh_core::ApproxTextEngine, NoWindow).unwrap();
        (host, engine, rx)
    }

    #[test]
    fn workspace_apps_full_hello_fits_wire_budget() {
        use aleph_protocol::{system_hello::negotiate_features, JsonRpcRequest, JsonRpcResponse};
        let params = hello();
        let id = json!("a".repeat(36));
        let request = JsonRpcRequest::with_id("system.hello", Some(json!(params)), id.clone());
        let features = negotiate_features(&params.features, &params.features);
        assert!(features.contains(&Feature::WorkspaceSelectionV4));
        assert!(aleph_protocol::system_hello::admits_workspace_apps(
            &features
        ));
        let response = JsonRpcResponse::success(
            id,
            json!({
                "protocol":params.protocol, "server":{"name":"aleph", "version":env!("CARGO_PKG_VERSION")},
                "connection_id":format!("ipc-{}", "a".repeat(36)), "features":features,
                "subject":"b".repeat(32), "first_ai_required":true,
                "limits":{"max_message_bytes":1024,"max_inflight_requests":8}
            }),
        );
        for frame in [
            serde_json::to_vec(&request).unwrap(),
            serde_json::to_vec(&response).unwrap(),
        ] {
            assert!(frame.len() <= 1024, "{} bytes", frame.len());
        }
    }

    #[test]
    #[ignore = "requires isolated Gateway from qa/workbench/remote.py"]
    fn remote_workbench_host() {
        use std::io::BufRead;
        let url = std::env::var("REMOTE_WORKBENCH_URL").unwrap();
        let (host, _engine, results) = start_update_probe(Target::Remote(url), None);
        for line in std::io::stdin().lock().lines() {
            let data: Value = serde_json::from_str(&line.unwrap()).unwrap();
            host.shared.host.send("test.request", data).unwrap();
            loop {
                let reply = results.recv_timeout(Duration::from_secs(40)).unwrap();
                println!("HOST {reply}");
                if reply.get("changed").is_none() {
                    break;
                }
            }
        }
    }

    #[test]
    fn update_bridge_is_idle_without_an_updater() {
        let (host, _engine, results) = start_update_probe(Target::Unavailable("offline"), None);
        host.shared
            .host
            .send("test.request", json!(["aleph.updateStatus", null]))
            .unwrap();
        assert_eq!(
            results.recv_timeout(Duration::from_secs(5)).unwrap(),
            json!({"state":"idle","revision":0})
        );
        host.shared
            .host
            .send(
                "test.request",
                json!(["aleph.updateInstall",{"revision":0}]),
            )
            .unwrap();
        assert_eq!(
            results.recv_timeout(Duration::from_secs(5)).unwrap(),
            "rejected"
        );
    }

    #[test]
    fn update_bridge_rejects_overflow_and_discards_requests_from_a_closed_view() {
        let (bridge, _publish, mut requests) = UpdateBridge::channel();
        let (host, engine, results) =
            start_update_probe(Target::Unavailable("offline"), Some(bridge));
        for _ in 0..2 {
            host.shared
                .host
                .send(
                    "test.request",
                    json!(["aleph.updateInstall", {"revision":1}]),
                )
                .unwrap();
        }
        assert_eq!(
            results.recv_timeout(Duration::from_secs(5)).unwrap(),
            "rejected"
        );
        let pending = requests.try_recv().unwrap();
        drop(engine);
        pending.apply(|_| panic!("a closed view started an install"));
    }

    #[test]
    fn update_bridge_waits_for_window_acceptance_on_local_and_remote() {
        for target in [
            Target::Local("missing-test.sock".into()),
            Target::Remote("wss://gw.example/ws".into()),
        ] {
            let (bridge, publish, mut requests) = UpdateBridge::channel();
            let (host, _engine, results) = start_update_probe(target, Some(bridge));
            let channel = host.shared.host.clone();
            let call = |name: &str, data: Value| {
                channel.send("test.request", json!([name, data])).unwrap()
            };
            let result = || results.recv_timeout(Duration::from_secs(5)).unwrap();
            call("aleph.updateStatus", json!({}));
            assert_eq!(result(), "rejected");
            for invalid in [
                json!(null),
                json!({}),
                json!([1]),
                json!({"revision":-1}),
                json!({"revision":0.5}),
                json!({"revision":4294967296_u64}),
                json!({"revision":1,"url":"wrong"}),
            ] {
                call("aleph.updateInstall", invalid);
                assert_eq!(result(), "rejected");
            }
            assert!(requests.try_recv().is_err());
            let mut offers = crate::update::offer::Offers::default();
            let mut package = nsh_updater::Available::default();
            package.version = "26.9.2".into();
            assert!(offers.begin_check(false));
            offers.checked(Ok(Some(package.clone())));
            let available = offers.status();
            publish.send_replace(available.clone());
            assert_eq!(result(), json!({"event":available}));
            call("aleph.updateStatus", Value::Null);
            assert_eq!(result(), available);
            let mut next_request = || {
                call("aleph.updateInstall", json!({"revision":1}));
                host.shared.runtime.block_on(async {
                    tokio::time::timeout(Duration::from_secs(5), requests.recv())
                        .await
                        .unwrap()
                        .unwrap()
                })
            };
            let request = next_request();
            assert!(results.try_recv().is_err());
            let installing = json!({"state":"installing","revision":2,"version":"26.9.2"});
            request.apply(|revision| {
                assert_eq!(offers.begin_install(revision).as_deref(), Some(&package));
                Some(offers.status())
            });
            assert_eq!(result(), installing);
            next_request()
                .apply(|revision| offers.begin_install(revision).map(|_| offers.status()));
            assert_eq!(result(), "rejected");
            let pending = next_request();
            drop(host);
            pending.apply(|_| panic!("closed Panel started an install"));
            assert_eq!(result(), "rejected");
        }
    }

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
        let params = json!({
            "type":"chat_answer","session_key":"agent:main:main","run_id":"r-1",
            "session_instance":"s","revision":"1",
            "block":{"catalog_version":2,"id":"a","fallback":"text","complete":true,
                "layout":[{"id":"t"}],"components":[{"type":"text","id":"t","text":"text"}],
                "inputs":{},"series":[]}
        });
        let answer: StreamEvent = serde_json::from_value(params.clone()).unwrap();
        assert_eq!(
            stream_event_payload(&answer).unwrap(),
            json!({ "topic": "stream.chat_answer", "data": params })
        );
        assert!(hello().features.contains(&Feature::ChatTranscript));
        assert!(hello().features.contains(&Feature::WorkspaceV1));
        assert!(hello().features.contains(&Feature::WorkspaceCatalogV2));
        assert!(aleph_protocol::system_hello::admits_selection_v4(
            &hello().features
        ));
        assert!(hello().features.contains(&Feature::WorkspaceSelectionV2));
        use aleph_protocol::workbench::selection::Component;
        for component in [Component::Paragraph, Component::Chart] {
            assert!(aleph_protocol::system_hello::admits_selection_v3(
                &hello().features,
                &component,
            ));
        }
        assert!(aleph_protocol::system_hello::admits_design_review(
            &hello().features
        ));
        assert!(hello().features.contains(&Feature::LiveEvents));
        assert!(hello().features.contains(&Feature::WorkspaceCatalogV1));
        assert!(hello().features.contains(&Feature::WorkspaceTradeV1));
        assert!(hello().features.contains(&Feature::WorkspaceTradeTimeV1));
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
        #[cfg(not(windows))]
        let socket = std::env::temp_dir().join("aleph.sock");
        #[cfg(windows)]
        let socket = PathBuf::from(r"\\.\pipe\aleph-panel-test");
        let remote = "wss://gw.example/ws";
        let remote_target = Target::resolve(Some(remote), Some(socket.clone().into()));
        assert_eq!(remote_target, Target::Remote(remote.into()));
        assert!(!remote_target.uses_desktop_ipc());
        #[cfg(all(any(unix, windows), feature = "embedded-core"))]
        {
            let bundled = Target::resolve(None, None);
            assert_eq!(bundled, Target::Bundled);
            assert!(bundled.uses_desktop_ipc());
        }
        #[cfg(not(all(any(unix, windows), feature = "embedded-core")))]
        assert!(matches!(
            Target::resolve(None, None),
            Target::Unavailable(_)
        ));
        assert!(matches!(
            Target::resolve(None, Some("aleph.sock".into())),
            Target::Unavailable(_)
        ));
        #[cfg(windows)]
        assert!(matches!(
            Target::resolve(None, Some(r"\\remote\pipe\aleph-panel-test".into())),
            Target::Unavailable(_)
        ));
        #[cfg(any(unix, windows))]
        assert_eq!(
            Target::resolve(None, Some(socket.clone().into())),
            Target::Local(socket)
        );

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
