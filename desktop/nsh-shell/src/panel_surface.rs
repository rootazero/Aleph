//! Shared registration and ownership for the native TSX Panel surface.

use std::cell::{Cell, RefCell};
use std::ffi::OsString;
use std::rc::Weak;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use nsh_base::theme;
use nsh_core::color::rgb;
use nsh_core::desktop::{TitleBarOptions, TitleBarStyle};
use nsh_core::element::desktop::WindowRef;
use nsh_core::prelude::{
    AdaptiveColor, AnyElement, Interactive, IntoElement, ParentElement, Signal, Styled, native, px,
    view,
};
use nsh_engine::HostChannel;
use serde::Deserialize;
use serde_json::Value;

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
const WINDOW_TOP: &str = "windowTop";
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

fn bind_local_restart(host: &panel_host::Handle) {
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
    aleph_panel_ui::install_panel_export_saver(|kind, bytes| Box::pin(save_panel_export(kind, bytes)));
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

async fn save_panel_export(kind: aleph_panel_ui::PanelExport, bytes: Vec<u8>) -> Result<bool, String> {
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

#[derive(Clone, Copy, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WindowTop {
    sidebar_width: f32,
    dark: bool,
    colors: Option<WindowTopColors>,
}

#[derive(Clone, Copy, Deserialize, PartialEq)]
struct WindowTopColors {
    background: u32,
    sidebar: u32,
    divider: u32,
}

pub(crate) fn title_bar() -> TitleBarOptions {
    let mut options = TitleBarOptions::default();
    options.style = TitleBarStyle::Hidden;
    options.height = Some(nsh_core::geometry::Points(34.0));
    options
}

pub(crate) fn window_top(window: WindowRef, top: Signal<Option<WindowTop>>) -> AnyElement {
    let color = move |fallback: AdaptiveColor, custom: fn(WindowTopColors) -> u32| match top.get() {
        Some(top) if top.dark => fallback.dark.into(),
        Some(top) => top.colors.map_or_else(
            || fallback.light.into(),
            |colors| rgb(custom(colors)).into(),
        ),
        None => fallback,
    };
    view()
        .h(move || px(window.title_bar().top.0))
        .flex_shrink_0()
        .window_drag(true)
        .bg(move || color(theme().background, |colors| colors.background))
        .child(
            view()
                .w(move || px(top.get().map_or(0.0, |top| top.sidebar_width)))
                .h_full()
                .bg(move || color(theme().sidebar, |colors| colors.sidebar))
                .border_r(move || {
                    px(if top.get().is_some_and(|top| top.sidebar_width > 0.0) {
                        1.0
                    } else {
                        0.0
                    })
                })
                .border_r_color(move || color(theme().sidebar_border, |colors| colors.divider)),
        )
        .into_element()
}

fn bind_window_top(channel: &HostChannel, emit: impl Fn(Value) + Send + Sync + 'static) {
    channel.handle("aleph.windowTop", move |call| {
        let Ok(top) = serde_json::from_value::<WindowTop>(call.data().clone()) else {
            return call.reject("Invalid Panel window top");
        };
        if !top.sidebar_width.is_finite() || top.sidebar_width < 0.0 {
            return call.reject("Invalid Panel sidebar width");
        }
        if top.colors.is_some_and(|colors| {
            [colors.background, colors.sidebar, colors.divider]
                .into_iter()
                .any(|color| color > 0xffffff)
        }) {
            return call.reject("Invalid Panel window colors");
        }
        emit(call.data().clone());
        call.resolve(Value::Null);
    });
}

pub(crate) fn render(gateway: Option<String>, top: Signal<Option<WindowTop>>) -> AnyElement {
    nsh_core::prelude::cleanup(move || {
        top.try_set(None);
    });
    let autostart = panel_host::AutostartTasks::default();
    native(SURFACE)
        .prop(TARGET_PROP, Value::String(gateway.unwrap_or_default()))
        .on_native_event(
            move |event: &nsh_core::element::NativeEvent| match event.name.as_ref() {
                WINDOW_TOP => {
                    if let Ok(chrome) = serde_json::from_value(event.data.clone()) {
                        top.try_set(Some(chrome));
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

fn parse_font_scale(data: &Value) -> Result<Option<f32>, &'static str> {
    if data.is_null() {
        return Ok(None);
    }
    match data.as_f64() {
        Some(scale) if FONT_SCALE_RANGE.contains(&scale) => Ok(Some(scale as f32)),
        _ => Err(FONT_SCALE_ERROR),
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
    fn second_surface_is_refused() {
        let first = Claim::acquire().expect("the first surface is admitted");
        assert!(Claim::acquire().is_none());
        drop(first);
        assert!(Claim::acquire().is_some());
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
