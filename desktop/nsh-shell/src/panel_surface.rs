//! Shared registration and ownership for the native TSX Panel surface.

use std::cell::{Cell, RefCell};
use std::ffi::OsString;
use std::rc::Weak;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use nsh_core::desktop::{TitleBarOptions, TitleBarStyle};
use nsh_core::geometry::{Edges, Points};
use nsh_core::prelude::{native, set_color_scheme, AnyElement, Appearance, IntoElement, Styled};
use nsh_engine::HostChannel;
use serde::Serialize;
use serde_json::{json, Value};

use crate::panel_host::{self, PANEL_APP_ID};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "linux")]
use linux as platform;
#[cfg(target_os = "macos")]
use macos as platform;
#[cfg(target_os = "windows")]
use windows as platform;

const SURFACE: &str = "aleph/panel-surface";
const TARGET_PROP: &str = "gateway";
const CHROME_PROP: &str = "chrome";
const WINDOW_SCHEME: &str = "windowScheme";
const WINDOW_CHROME_CHANGED: &str = "aleph.windowChrome.changed";
/// A title bar inset past this is not a real window's.
const MAX_CHROME_POINTS: f64 = 4096.0;
const AUTOSTART: &str = "autostart";

const BUNDLE: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../interfaces/panel/out-bundle/bundle.js"
));
const CAPABILITIES: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../interfaces/panel/out-bundle/capabilities.json"
));
const FONT_SCALE: &str = "aleph.fontScale";
const FONT_SCALE_RANGE: std::ops::RangeInclusive<f64> = 0.5..=3.0;
const FONT_SCALE_ERROR: &str = "font scale must be a number from 0.5 to 3";

static LOCAL_SOCKET: OnceLock<Option<OsString>> = OnceLock::new();
static UPDATES: OnceLock<panel_host::UpdateBridge> = OnceLock::new();

pub(crate) fn install_update_bridge(bridge: panel_host::UpdateBridge) {
    let _ = UPDATES.set(bridge);
}

#[cfg(all(
    feature = "embedded-core",
    any(target_os = "linux", target_os = "macos")
))]
static LOCAL_RESTART: OnceLock<crate::local_restart::LocalRestart> = OnceLock::new();

#[cfg(all(
    feature = "embedded-core",
    any(target_os = "linux", target_os = "macos")
))]
pub(crate) fn install_local_service(service: crate::local_service::LocalService) {
    let _ = LOCAL_RESTART.set(crate::local_restart::LocalRestart::new(service));
}

fn bind_desktop_actions(host: &panel_host::Handle) {
    host.bind_updates(UPDATES.get().cloned());
    #[cfg(all(
        feature = "embedded-core",
        any(target_os = "linux", target_os = "macos")
    ))]
    host.bind_local_restart(LOCAL_RESTART.get().cloned());
    #[cfg(not(all(
        feature = "embedded-core",
        any(target_os = "linux", target_os = "macos")
    )))]
    host.bind_unavailable_local_restart();
}
static LIVE: AtomicBool = AtomicBool::new(false);
// Queued UI effects can only apply to the surface that accepted them.
static SURFACE_NUMBER: AtomicU64 = AtomicU64::new(0);

thread_local! {
    static SURFACE_VISIBLE: Cell<bool> = const { Cell::new(true) };
    static SURFACE_HOST: RefCell<Weak<panel_host::Handle>> = const { RefCell::new(Weak::new()) };
}

fn install_host(local_socket: Option<OsString>) -> bool {
    if LOCAL_SOCKET.set(local_socket).is_err() {
        return false;
    }
    aleph_panel_ui::install_artifact_saver(|session_key, id, source| {
        Box::pin(save_artifact(session_key, id, source))
    });
    aleph_panel_ui::install_panel_export_saver(|kind, bytes| {
        Box::pin(save_panel_export(kind, bytes))
    });
    true
}

pub(crate) fn register(local_socket: Option<OsString>) {
    if install_host(local_socket) {
        platform::register();
    }
}

#[cfg(feature = "packaged-tsx-panel")]
pub(crate) fn activate_packaged() {
    if install_host(None) {
        platform::register_packaged_ui_sets();
    }
}

#[cfg(feature = "packaged-tsx-panel")]
pub(crate) use platform::register_components as register_packaged_components;

async fn save_panel_export(
    kind: aleph_panel_ui::PanelExport,
    bytes: Vec<u8>,
) -> Result<bool, String> {
    use nsh_core::{element::host_call, file_dialog::SaveDialog, prelude::pick_save_path};
    let binding = host_call(panel_host::artifact_save::BINDING_METHOD, Value::Null)
        .await
        .map_err(|_| "The desktop Panel has stopped")?;
    let binding = binding.as_str().ok_or("The desktop Panel has stopped")?;
    let scope = panel_host::artifact_save::SaveScope::open(binding)?;
    let Some(path) = pick_save_path(SaveDialog::new().file_name(kind.filename())).await? else {
        return Ok(false);
    };
    scope.save_export(path, bytes).await?;
    Ok(true)
}

async fn save_artifact(
    session_key: String,
    id: String,
    source: aleph_protocol::artifact::ArtifactSource,
) -> Result<bool, String> {
    use nsh_core::{element::host_call, file_dialog::SaveDialog, prelude::pick_save_path};

    let binding = host_call(panel_host::artifact_save::BINDING_METHOD, Value::Null)
        .await
        .map_err(|_| "The desktop Panel has stopped")?;
    let binding = binding.as_str().ok_or("The desktop Panel has stopped")?;
    let save = panel_host::artifact_save::prepare(binding, session_key, id, source).await?;
    let Some(path) = pick_save_path(SaveDialog::new().file_name(save.filename())).await? else {
        return Ok(false);
    };
    save.save(path).await?;
    Ok(true)
}

pub(crate) fn registered() -> bool {
    LOCAL_SOCKET.get().is_some()
}

#[cfg(all(feature = "embedded-core", any(unix, windows)))]
pub(crate) fn uses_bundled_gateway() -> bool {
    matches!(LOCAL_SOCKET.get(), Some(None))
}

/// The host window's custom title bar in points: its height and the widths
/// the system window buttons take on each side. All zero without one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
pub(crate) struct WindowChrome {
    top: f32,
    left: f32,
    right: f32,
}

impl WindowChrome {
    fn from_insets(top: f64, left: f64, right: f64) -> Option<Self> {
        // Check the original values before narrowing. NaN and infinities are outside the range.
        [top, left, right]
            .into_iter()
            .all(|value| (0.0..=MAX_CHROME_POINTS).contains(&value))
            .then_some(Self {
                top: top as f32,
                left: left as f32,
                right: right as f32,
            })
    }
}

/// `None` when any reported edge is not a plausible inset.
pub(crate) fn window_chrome(edges: Edges<Points>) -> Option<WindowChrome> {
    WindowChrome::from_insets(
        edges.top.0.into(),
        edges.left.0.into(),
        edges.right.0.into(),
    )
}

/// The appearance the Panel asks its host window to take.
pub(crate) fn scheme_of(data: &Value) -> Option<Appearance> {
    let data = data.as_object()?;
    if data.len() != 1 {
        return None;
    }
    match data.get("scheme")?.as_str()? {
        "light" => Some(Appearance::Light),
        "dark" => Some(Appearance::Dark),
        _ => None,
    }
}

pub(crate) fn title_bar() -> TitleBarOptions {
    let mut options = TitleBarOptions::default();
    options.style = TitleBarStyle::Hidden;
    options.height = Some(nsh_core::geometry::Points(34.0));
    options
}

/// `aleph.windowChrome()`: the geometry the host element last reported.
fn bind_window_chrome(channel: &HostChannel, current: Arc<Mutex<WindowChrome>>) {
    channel.handle("aleph.windowChrome", move |call| {
        let chrome = *current.lock().unwrap_or_else(PoisonError::into_inner);
        call.resolve(json!(chrome));
    });
}

/// Keeps the geometry the native element is given, and tells the Panel when
/// it changes.
fn apply_window_chrome(
    channel: &HostChannel,
    current: &Mutex<WindowChrome>,
    value: Option<&Value>,
) {
    let Some(chrome) = value.and_then(|value| {
        WindowChrome::from_insets(
            value.get("top")?.as_f64()?,
            value.get("left")?.as_f64()?,
            value.get("right")?.as_f64()?,
        )
    }) else {
        eprintln!(
            "NSH TSX Panel window chrome was rejected: expected finite insets from 0 to {MAX_CHROME_POINTS} points"
        );
        return;
    };
    {
        let mut current = current.lock().unwrap_or_else(PoisonError::into_inner);
        if *current == chrome {
            return;
        }
        *current = chrome;
    }
    if let Err(error) = channel.send(WINDOW_CHROME_CHANGED, json!(chrome)) {
        eprintln!("NSH TSX Panel window chrome was not sent: {error}");
    }
}

/// `aleph.windowScheme({ scheme })`: the host window follows the Panel's
/// light or dark scheme.
fn bind_window_scheme(channel: &HostChannel, emit: impl Fn(Value) + Send + Sync + 'static) {
    channel.handle("aleph.windowScheme", move |call| {
        if scheme_of(call.data()).is_none() {
            return call.reject("Invalid Panel window scheme");
        }
        emit(call.data().clone());
        call.resolve(Value::Null);
    });
}

pub(crate) fn render(gateway: Option<String>) -> AnyElement {
    // The window outlives the Panel: hand it back to the system's scheme.
    nsh_core::prelude::cleanup(|| set_color_scheme(Appearance::System));
    let autostart = panel_host::AutostartTasks::default();
    native(SURFACE)
        .prop(TARGET_PROP, Value::String(gateway.unwrap_or_default()))
        // Read in the host's component, so this is the host window's title
        // bar, and reading it follows later changes such as full screen.
        .prop(CHROME_PROP, || {
            json!(window_chrome(nsh_core::element::desktop::title_bar()).unwrap_or_default())
        })
        .on_native_event(
            move |event: &nsh_core::element::NativeEvent| match event.name.as_ref() {
                WINDOW_SCHEME => {
                    if let Some(appearance) = scheme_of(&event.data) {
                        set_color_scheme(appearance);
                    }
                }
                AUTOSTART => {
                    if let Ok(id) = serde_json::from_value(event.data.clone()) {
                        autostart.apply(id);
                    }
                }
                _ => {}
            },
        )
        .flex_1()
        .into_element()
}

pub(crate) fn set_voice_visible(visible: bool) {
    if registered() {
        SURFACE_VISIBLE.set(visible);
        if let Some(host) = SURFACE_HOST.with_borrow(Weak::upgrade) {
            // Close the start gate before queuing any playback cleanup.
            host.set_visible(visible);
        }
        #[cfg(target_os = "macos")]
        macos::set_playback_visible(visible);
    }
}

fn target(name: &str, value: Option<&Value>) -> Option<panel_host::Target> {
    if name != TARGET_PROP {
        return None;
    }
    let gateway = value?.as_str()?;
    let remote = (!gateway.is_empty()).then_some(gateway);
    Some(panel_host::Target::resolve(
        remote,
        LOCAL_SOCKET.get()?.clone(),
    ))
}

// MessageBody uses nsh-base 0.8 TextView, whose BODY_SIZE is 15 logical points.
const CHAT_BODY_POINTS: f32 = 15.0;
const FONT_REQUEST_ERROR: &str = "expected font factor, family and points, with null for defaults";

// Only acknowledge changes on the UI thread, after checking the surface generation.
fn finish_font_call(view: Option<&platform::AppView>, call: nsh_engine::HostCall) {
    let Some(view) = view else {
        return call.reject("panel surface is no longer available");
    };
    let result = apply_font_request(
        call.data(),
        |factor| view.set_font_scale(factor),
        |theme| view.set_theme_overrides(theme).is_ok(),
        |family| platform::family_available(view, family),
    );
    match result {
        Ok(reply) => call.resolve(reply),
        Err(message) => call.reject(message),
    }
}

fn parse_font_scale(data: &Value) -> Result<Option<f32>, &'static str> {
    if data.is_null() {
        return Ok(None);
    }
    match data.as_f64() {
        Some(scale) if FONT_SCALE_RANGE.contains(&scale) => Ok(Some(scale as f32)),
        _ => Err(FONT_SCALE_ERROR),
    }
}

fn apply_font_request(
    data: &Value,
    set_scale: impl FnOnce(Option<f32>),
    set_theme: impl FnOnce(Option<&str>) -> bool,
    available: impl FnOnce(&str) -> Option<bool>,
) -> Result<Value, &'static str> {
    if !data.is_object() {
        set_scale(parse_font_scale(data)?);
        return Ok(Value::Null);
    }
    let preset = parse_font_scale(data.get("factor").ok_or(FONT_REQUEST_ERROR)?)?;
    // NSH accepts any positive scale. Only the legacy factor is bounded to 0.5..=3.
    let factor = match data.get("points") {
        Some(Value::Null) => preset,
        Some(points) if preset.is_none() => match points.as_u64() {
            Some(n @ 6..=72) => Some(n as f32 / CHAT_BODY_POINTS),
            _ => return Err("font size must be 6 to 72 whole points"),
        },
        _ => return Err(FONT_REQUEST_ERROR),
    };
    let family = match data.get("family") {
        Some(Value::Null) => None,
        Some(Value::String(name))
            if !name.trim().is_empty()
                && !name.contains([',', '"', '\''])
                && !name.contains(char::is_control) =>
        {
            Some(name.trim())
        }
        _ => return Err(FONT_REQUEST_ERROR),
    };

    let family = apply_font_family(family, set_theme, available);
    set_scale(factor);
    Ok(json!({
        "factor": factor,
        "family": family,
        "size": if factor.is_some() { "applied" } else { "inherited" },
    }))
}

fn apply_font_family(
    family: Option<&str>,
    set_theme: impl FnOnce(Option<&str>) -> bool,
    available: impl FnOnce(&str) -> Option<bool>,
) -> &'static str {
    // Host tokens overlay the app's palette. None removes only the host overrides.
    let (theme, status) = match family {
        None => (None, "inherited"),
        Some(name) => {
            let file = json!({"cssVars": {"theme": {"font-sans": name}}}).to_string();
            // NSH silently drops CSS generic names. Never report them as applied.
            let supported = nsh_base::theme_overrides(&file)
                .is_ok_and(|tokens| tokens.font("font-sans").is_some());
            if !supported {
                return "unsupported";
            }
            match available(name) {
                Some(false) => (None, "missing"),
                Some(true) => (Some(file), "applied"),
                None => (Some(file), "unverified"),
            }
        }
    };
    if set_theme(theme.as_deref()) {
        status
    } else {
        "unsupported"
    }
}

struct Claim;

impl Claim {
    fn acquire() -> Option<Claim> {
        LIVE.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| Claim)
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        LIVE.store(false, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn window_chrome_accepts_reported_edges() {
        let edges = Edges {
            top: Points(28.0),
            left: Points(78.0),
            right: Points(0.0),
            bottom: Points(0.0),
        };
        assert_eq!(
            window_chrome(edges),
            Some(WindowChrome {
                top: 28.0,
                left: 78.0,
                right: 0.0
            })
        );
    }

    #[test]
    fn window_chrome_rejects_bad_edges() {
        for bad in [f32::NAN, f32::INFINITY, -1.0, 4096.5] {
            let edges = Edges {
                top: Points(bad),
                left: Points(0.0),
                right: Points(0.0),
                bottom: Points(0.0),
            };
            assert_eq!(window_chrome(edges), None, "{bad}");
        }
    }

    #[test]
    fn apply_window_chrome_rejects_invalid_native_insets() {
        let channel = HostChannel::default();
        let last_valid = WindowChrome {
            top: 28.0,
            left: 78.0,
            right: 0.0,
        };
        for bad in [
            json!({"top": 34, "left": -1, "right": 0}),
            json!({"top": 34, "left": 78, "right": 4097}),
            // Narrowing to f32 can round invalid values to the range endpoints.
            json!({"top": 34, "left": -1e-50, "right": 0}),
            json!({"top": 34, "left": 78, "right": 4096.00001}),
            // The JSON number is finite but overflows the f32 inset.
            json!({"top": 1e100, "left": 78, "right": 0}),
        ] {
            let current = Mutex::new(last_valid);
            apply_window_chrome(&channel, &current, Some(&bad));
            assert_eq!(current.into_inner().unwrap(), last_valid, "{bad}");
        }
    }

    #[test]
    fn apply_window_chrome_updates_from_valid_native_insets() {
        let channel = HostChannel::default();
        let current = Mutex::new(WindowChrome::default());
        let value = json!({"top": 34, "left": 0, "right": 4096});
        apply_window_chrome(&channel, &current, Some(&value));
        assert_eq!(
            current.into_inner().unwrap(),
            WindowChrome {
                top: 34.0,
                left: 0.0,
                right: 4096.0,
            },
        );
    }

    #[test]
    fn scheme_of_reads_light_and_dark_only() {
        assert_eq!(
            scheme_of(&json!({"scheme": "light"})),
            Some(Appearance::Light)
        );
        assert_eq!(
            scheme_of(&json!({"scheme": "dark"})),
            Some(Appearance::Dark)
        );
        for bad in [
            json!(null),
            json!({"scheme": "system"}),
            json!({"scheme": 1}),
            json!({"ground": 0}),
            json!({"scheme": "light", "ground": 0}),
        ] {
            assert_eq!(scheme_of(&bad), None, "{bad}");
        }
    }

    #[test]
    fn second_surface_is_refused() {
        let first = Claim::acquire().expect("the first surface is admitted");
        assert!(Claim::acquire().is_none());
        drop(first);
        assert!(Claim::acquire().is_some());
    }

    #[test]
    fn legacy_font_scale_leaves_the_family_alone() {
        for (input, factor) in [(json!(1.25), Some(1.25)), (Value::Null, None)] {
            let mut applied = None;
            let response = apply_font_request(
                &input,
                |scale| applied = Some(scale),
                |_| panic!("legacy calls do not touch the theme"),
                |_| unreachable!(),
            );
            assert_eq!(response, Ok(Value::Null));
            assert_eq!(applied, Some(factor));
        }
    }

    #[test]
    fn fixed_points_scale_the_chat_body_and_override_only_the_sans_token() {
        for points in [6, 15, 72] {
            let mut applied = None;
            let mut theme = None;
            let reply = apply_font_request(
                &json!({"factor": null, "family": "思源 黑体", "points": points}),
                |scale| applied = scale,
                |file| {
                    theme = Some(nsh_base::theme_overrides(file.unwrap()).unwrap());
                    true
                },
                |family| Some(family == "思源 黑体"),
            )
            .unwrap();
            let theme = theme.unwrap();
            assert_eq!(theme.font("font-sans").unwrap().as_ref(), "思源 黑体");
            assert_eq!(theme.fonts().count(), 1);
            assert_eq!(theme.colors().count(), 0);
            assert_eq!(applied.unwrap() * 15.0, points as f32);
            assert_eq!(
                reply,
                json!({"factor": applied, "family": "applied", "size": "applied"})
            );
        }
    }

    #[test]
    fn family_fallback_reset_and_unknown_availability_have_distinct_replies() {
        for (family, available, status, override_set) in [
            (Some("Inter"), None, "unverified", true),
            (Some("Absent"), Some(false), "missing", false),
            (None, None, "inherited", false),
        ] {
            let mut theme_set = None;
            let reply = apply_font_request(
                &json!({"factor": null, "family": family, "points": null}),
                |factor| assert_eq!(factor, None),
                |theme| {
                    theme_set = Some(theme.is_some());
                    true
                },
                |_| available,
            );
            assert_eq!(theme_set, Some(override_set));
            assert_eq!(
                reply,
                Ok(json!({"factor": null, "family": status, "size": "inherited"}))
            );
        }
    }

    #[test]
    fn ignored_theme_token_preserves_the_previous_override() {
        let reply = apply_font_request(
            &json!({"factor": null, "family": "system-ui", "points": null}),
            |factor| assert_eq!(factor, None),
            |_| panic!("must preserve the existing override"),
            |_| unreachable!(),
        );
        assert_eq!(
            reply,
            Ok(json!({"factor": null, "family": "unsupported", "size": "inherited"}))
        );
    }

    #[test]
    fn rejected_family_override_still_applies_the_scale_preset() {
        let reply = apply_font_request(
            &json!({"factor": 1.25, "family": "Inter", "points": null}),
            |factor| assert_eq!(factor, Some(1.25)),
            |_| false,
            |_| Some(true),
        );
        assert_eq!(
            reply,
            Ok(json!({"factor": 1.25, "family": "unsupported", "size": "applied"}))
        );
    }

    #[test]
    fn invalid_font_requests_never_change_the_view() {
        for bad in [
            json!({}),
            json!({"factor": 1, "family": null, "points": 13}),
            json!({"factor": 3.01, "family": null, "points": null}),
            json!({"factor": null, "family": false, "points": null}),
            json!({"factor": null, "family": "A,B", "points": null}),
            json!({"factor": null, "family": "A\nB", "points": null}),
            json!({"factor": null, "family": "", "points": null}),
            json!({"factor": null, "family": null, "points": 5}),
            json!({"factor": null, "family": null, "points": 73}),
            json!({"factor": null, "family": null, "points": 12.5}),
        ] {
            assert!(
                apply_font_request(
                    &bad,
                    |_| unreachable!(),
                    |_| unreachable!(),
                    |_| unreachable!()
                )
                .is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn font_scale_accepts_a_bounded_factor_or_null() {
        assert_eq!(parse_font_scale(&json!(1.25)), Ok(Some(1.25)));
        assert_eq!(parse_font_scale(&json!(3)), Ok(Some(3.0)));
        assert_eq!(parse_font_scale(&Value::Null), Ok(None));
        for bad in [
            json!(0),
            json!(-1),
            json!(0.4),
            json!(1e300),
            json!("big"),
            json!(true),
        ] {
            assert_eq!(parse_font_scale(&bad), Err(FONT_SCALE_ERROR));
        }
    }
}
