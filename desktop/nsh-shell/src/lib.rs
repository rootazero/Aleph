//! Aleph's desktop host as an nsh Rust app. nsh.json names [`App`] as the
//! root the nsh runner mounts in the packaged app; the `aleph-nsh-shell`
//! binary runs the same root through [`run_command_line`] for status
//! queries, `--connect` and debug QA.

#[cfg(target_os = "linux")]
extern crate aleph_nsh_platform as nsh_platform_linux;
#[cfg(target_os = "windows")]
extern crate aleph_nsh_platform as nsh_platform_windows;

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
fn host_locale() -> aleph_i18n::Locale {
    aleph_i18n::Locale::resolve(nsh_core::prelude::locale().as_str())
}

mod autostart;
mod credentials;
mod deep_link;
mod gateway_probe;
mod launch;
#[cfg(all(
    feature = "embedded-core",
    any(test, feature = "tsx-panel"),
    any(target_os = "linux", target_os = "macos")
))]
mod local_restart;
#[cfg(feature = "embedded-core")]
mod local_service;
mod platform;
mod shell_host;
mod target_store;

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
mod app;
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
mod cli;
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
mod connect_form;
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
mod external_link;
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
mod ipc_status;
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
mod menu;
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
mod panel_bridge;
#[cfg(any(test, feature = "tsx-panel"))]
#[cfg_attr(
    all(test, not(feature = "tsx-panel")),
    expect(
        dead_code,
        reason = "Host unit tests build the bindings without their panel_surface callers"
    )
)]
mod panel_host;
#[cfg(all(
    feature = "tsx-panel",
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]
mod panel_surface;
#[cfg(all(target_os = "macos", feature = "embedded-core"))]
mod perm_monitor;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
mod shell_operator;
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
mod update;
#[cfg(any(test, feature = "tsx-panel"))]
// Hosts without a native player still share voice link admission.
#[cfg_attr(all(not(target_os = "macos"), not(test)), allow(dead_code))]
mod voice_playback;

#[cfg(all(
    feature = "tsx-panel",
    not(any(target_os = "linux", target_os = "macos", target_os = "windows"))
))]
compile_error!("tsx-panel requires a desktop AppView adapter");

#[cfg(all(target_os = "macos", debug_assertions))]
#[path = "../../../qa/phase9_clock.rs"]
mod clock;

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub use app::app_with_private_enrollment;
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
pub use app::App;
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
pub use cli::run as run_command_line;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub use shell_operator::{NativeEnrollmentSelection, PrivateEnrollmentLink};

/// The app's UI set (nsh.json `"rust"`): the nsh runner mounts [`App`] from it.
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
#[nsh_core::prelude::native_module("aleph/native")]
fn native(registry: &mut nsh_core::prelude::Registry) {
    registry.assets(nsh_core::prelude::assets!());
    registry.register::<App>();
}

#[cfg(all(feature = "packaged-tsx-panel", target_os = "linux"))]
#[nsh_core::prelude::native_components(linux)]
fn packaged_panel_components(components: &nsh_platform_linux::Components) {
    panel_surface::register_packaged_components(components);
}

#[cfg(all(feature = "packaged-tsx-panel", target_os = "macos"))]
#[nsh_core::prelude::native_components(macos)]
fn packaged_panel_components(components: &nsh_platform_macos::Components) {
    panel_surface::register_packaged_components(components);
}

#[cfg(all(feature = "packaged-tsx-panel", target_os = "windows"))]
#[nsh_core::prelude::native_components(windows)]
fn packaged_panel_components(components: &nsh_platform_windows::Components) {
    panel_surface::register_packaged_components(components);
}
