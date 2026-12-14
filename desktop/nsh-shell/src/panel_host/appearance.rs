//! Per-user appearance calls stay in the native host. The connection only
//! determines whether the caller may also access the other local surface.
use super::{HostCall, Shared, Target};
use serde::Deserialize;
use serde_json::{json, Value};
use shared_ui_logic::prefs::{
    appearance::Appearance,
    config::{Edit, Surface},
    store::{AppearanceStore, Change},
};
use std::{io, sync::Arc};

pub(super) const METHOD: &str = "aleph.appearance";
#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "camelCase", deny_unknown_fields)]
enum Request {
    Import { appearance: Appearance },
    Read { target: Surface },
    Edit { target: Surface, edit: Edit },
    Axis { axis: String, value: String },
    Reset,
}
fn allows(
    connection: &Target,
    target: Surface,
    closed: bool,
    ready: bool,
    attempt: u64,
    current: u64,
) -> bool {
    !closed
        && (target == Surface::Desktop
            || (connection.uses_desktop_ipc() && ready && attempt == current))
}
fn permitted(shared: &Shared, target: Surface, attempt: u64) -> bool {
    let link = shared.link();
    let ready = target == Surface::Tui
        && link.state == "connected"
        && link
            .client
            .as_ref()
            .is_some_and(|c| c.with_ready_local_connection(|| ()).is_some());
    allows(
        &shared.target,
        target,
        link.closed,
        ready,
        attempt,
        link.attempt,
    )
}
fn handle(shared: &Arc<Shared>, attempt: u64, request: Request) -> io::Result<Value> {
    let (target, change) = match request {
        Request::Read { target } => (target, None),
        Request::Edit { target, edit } => (target, Some(Change::Edit(edit))),
        Request::Import { appearance } => (Surface::Desktop, Some(Change::Import(appearance))),
        Request::Axis { axis, value } => (Surface::Desktop, Some(Change::Axis(axis, value))),
        Request::Reset => (Surface::Desktop, Some(Change::ResetAppearance)),
    };
    let allowed = || permitted(shared, target, attempt);
    let denied = || {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            "TUI preferences require a live local Desktop IPC connection",
        )
    };
    if !allowed() {
        return Err(denied());
    }
    let store = AppearanceStore::local()?;
    if shared.appearance_watch.get().is_none() {
        let weak = Arc::downgrade(shared);
        if let Ok(watch) = store.watch(Surface::Desktop, move |surface| {
            if surface == Surface::Desktop {
                if let Some(host) = weak.upgrade() {
                    let _ = host
                        .host
                        .send("aleph.appearance.changed", json!({"target":surface}));
                }
            }
        }) {
            let _ = shared.appearance_watch.set(watch);
        }
    }
    let snapshot = match change {
        Some(edit) => store.update(target, edit, allowed)?,
        None => store.read(target)?,
    };
    if !allowed() {
        return Err(denied());
    }
    Ok(
        json!({"target":target,"revision":snapshot.revision,"canEditTui":permitted(shared,Surface::Tui,attempt),
        "watching":shared.appearance_watch.get().is_some(),
        "appearance":(target==Surface::Desktop).then(||snapshot.desktop()),
        "family":snapshot.family(),"points":snapshot.points(),"theme":snapshot.theme}),
    )
}
pub(super) fn dispatch(shared: &Arc<Shared>, mut call: HostCall) {
    let Ok(request) = serde_json::from_value(call.take_data()) else {
        return call.reject("Invalid appearance request");
    };
    let attempt = shared.link().attempt;
    let host = shared.clone();
    shared
        .runtime
        .spawn_blocking(move || match handle(&host, attempt, request) {
            Ok(value) => call.resolve(value),
            Err(e) => call.reject(e.to_string()),
        });
}

#[cfg(test)]
mod appearance_scope {
    use super::*;
    #[test]
    fn remote_localhost_is_still_remote_and_expired_attempts_cannot_write() {
        let remote = Target::Remote("ws://127.0.0.1:6100".into());
        let local = Target::Local("/tmp/test".into());
        assert!(allows(&remote, Surface::Desktop, false, false, 1, 2));
        assert!(!allows(&remote, Surface::Tui, false, true, 1, 1));
        assert!(allows(&local, Surface::Tui, false, true, 1, 1));
        assert!(!allows(&local, Surface::Tui, false, false, 1, 1));
        assert!(!allows(&local, Surface::Tui, false, true, 1, 2));
        assert!(!allows(&local, Surface::Desktop, true, true, 1, 1));
    }
}
