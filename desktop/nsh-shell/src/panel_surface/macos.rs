//! AppKit adapter for the native TSX Panel.

use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use nsh_engine::HostChannel;
use nsh_platform_macos::objc2::rc::Retained;
use nsh_platform_macos::objc2::MainThreadMarker;
use nsh_platform_macos::objc2_app_kit::NSView;
use nsh_platform_macos::{
    AppOptions, AppView, Bundle, ComponentContext, Components, NativeComponent,
};
use serde_json::{json, Value};

use super::{
    parse_font_scale, target, Claim, BUNDLE, CAPABILITIES, FONT_SCALE, PANEL_APP_ID, SURFACE,
    SURFACE_HOST, SURFACE_NUMBER, SURFACE_VISIBLE,
};
use crate::panel_host;
use crate::voice_playback::macos as voice_playback;

thread_local! {
    /// The live surface and view, on the main thread.
    static SURFACE_VIEW: RefCell<(u64, Weak<AppView>)> = const { RefCell::new((0, Weak::new())) };
}

pub(super) fn register() {
    nsh_platform_macos::set_ui_sets(vec![
        nsh_base::registry(),
        aleph_panel_ui::__nsh_native_module(),
    ]);
    nsh_platform_macos::set_components(register_components);
}

pub(super) fn set_playback_visible(visible: bool) {
    voice_playback::set_visible(visible);
}

#[cfg(feature = "packaged-tsx-panel")]
pub(super) fn register_packaged_ui_sets() {
    nsh_platform_macos::set_ui_sets(vec![
        nsh_base::registry(),
        crate::__nsh_native_module(),
        aleph_panel_ui::__nsh_native_module(),
    ]);
}

pub(crate) fn register_components(components: &Components) {
    components.register(SURFACE, Rc::new(make_surface));
}

fn make_surface(context: ComponentContext) -> Box<dyn NativeComponent> {
    let mtm = MainThreadMarker::new().expect("native components are made on the main thread");
    let Some(claim) = Claim::acquire() else {
        eprintln!("NSH TSX Panel refused a second surface");
        context.emit(
            "refused",
            json!({ "reason": "another Panel surface is live" }),
        );
        return Box::new(RefusedSurface {
            view: NSView::new(mtm),
        });
    };
    let channel = HostChannel::default();
    let autostart = context.clone();
    let chrome = Arc::<Mutex<super::WindowChrome>>::default();
    super::bind_window_chrome(&channel, chrome.clone());
    let window_scheme = context.clone();
    super::bind_window_scheme(&channel, move |data| {
        window_scheme.emit(super::WINDOW_SCHEME, data)
    });
    let view = AppView::new(
        mtm,
        AppOptions {
            app_id: PANEL_APP_ID.to_owned(),
            host: channel.clone(),
            ..AppOptions::default()
        },
    );
    Box::new(PanelSurface {
        surface_number: 0,
        view,
        channel,
        chrome,
        host: None,
        target: None,
        autostart,
        _claim: claim,
    })
}

impl PanelSurface {
    fn mount(&mut self, target: panel_host::Target) {
        let surface_number = SURFACE_NUMBER.fetch_add(1, Ordering::Relaxed) + 1;
        self.surface_number = surface_number;
        self.channel.handle(FONT_SCALE, move |call| {
            handle_font_scale(surface_number, call)
        });
        let playback_admission = Arc::new(crate::voice_playback::admission::Admission::default());
        voice_playback::mount(surface_number, &self.channel, playback_admission.clone());
        let visible = SURFACE_VISIBLE.get();
        voice_playback::set_visible(visible);
        match panel_host::Handle::start(
            self.channel.clone(),
            target,
            visible,
            true,
            playback_admission,
            move || voice_playback::connection_lost(surface_number),
        ) {
            Ok(host) => {
                super::bind_desktop_actions(&host);
                let context = self.autostart.clone();
                host.bind_autostart(move |id| context.emit(super::AUTOSTART, id));
                let host = Rc::new(host);
                SURFACE_HOST.with_borrow_mut(|slot| *slot = Rc::downgrade(&host));
                self.host = Some(host);
            }
            Err(error) => eprintln!("NSH TSX Panel host refused to start: {error}"),
        }
        SURFACE_VIEW.with_borrow_mut(|slot| *slot = (surface_number, Rc::downgrade(&self.view)));
        match Bundle::source(BUNDLE.to_owned()).with_capabilities_json(Some(CAPABILITIES)) {
            Ok(bundle) => self
                .view
                .load(bundle.with_app_id(Some(PANEL_APP_ID)).into()),
            Err(error) => eprintln!("NSH TSX Panel bundle refused: {error}"),
        }
    }

    fn unmount(&mut self) {
        if self.target.take().is_none() {
            return;
        }
        // Invalidate the host's IPC admission before cancelling playback.
        SURFACE_HOST.with_borrow_mut(|slot| *slot = Weak::new());
        drop(self.host.take());
        voice_playback::unmount(self.surface_number, &self.channel);
        self.view.stop();
        self.channel.remove_handler(FONT_SCALE);
        SURFACE_VIEW.with_borrow_mut(|slot| *slot = (0, Weak::new()));
    }
}

/// `aleph.fontScale(scale)`: a factor of the system's text size (0.5 to 3),
/// or `null` to follow the system again. The answer does not wait for the
/// main thread; a change for a surface that went away in between is dropped,
/// even when a new surface took its place.
fn handle_font_scale(surface_number: u64, call: nsh_engine::HostCall) {
    let scale = match parse_font_scale(call.data()) {
        Ok(scale) => scale,
        Err(message) => return call.reject(message),
    };
    dispatch2::DispatchQueue::main().exec_async(move || {
        let view = SURFACE_VIEW.with(|surface| {
            let (live_number, view) = &*surface.borrow();
            (*live_number == surface_number)
                .then(|| view.upgrade())
                .flatten()
        });
        if let Some(view) = view {
            view.set_font_scale(scale);
        }
    });
    call.resolve(Value::Null);
}

/// Drops the IPC host and the player before stopping the app and releasing
/// the surface claim.
struct PanelSurface {
    surface_number: u64,
    view: Rc<AppView>,
    /// Kept to remove the surface-owned handlers.
    channel: HostChannel,
    chrome: Arc<Mutex<super::WindowChrome>>,
    host: Option<Rc<panel_host::Handle>>,
    target: Option<panel_host::Target>,
    autostart: ComponentContext,
    _claim: Claim,
}

impl NativeComponent for PanelSurface {
    fn view(&self) -> Retained<NSView> {
        self.view.view()
    }

    fn set_prop(&mut self, name: &str, value: Option<&Value>) {
        if name == super::CHROME_PROP {
            super::apply_window_chrome(&self.channel, &self.chrome, value);
        }
        if let Some(target) = target(name, value) {
            if self.target.as_ref() != Some(&target) {
                self.unmount();
                self.target = Some(target.clone());
                self.mount(target);
            }
        }
    }
}

impl Drop for PanelSurface {
    fn drop(&mut self) {
        self.unmount();
    }
}

struct RefusedSurface {
    view: Retained<NSView>,
}

impl NativeComponent for RefusedSurface {
    fn view(&self) -> Retained<NSView> {
        self.view.clone()
    }

    fn set_prop(&mut self, _name: &str, _value: Option<&Value>) {}
}
