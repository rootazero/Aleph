//! Win32 adapter for the native TSX Panel.

use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use nsh_engine::{HostCall, HostChannel};
use nsh_platform_windows::windows::Win32::Foundation::HWND;
use nsh_platform_windows::windows::Win32::UI::WindowsAndMessaging::DestroyWindow;
use nsh_platform_windows::{
    AppOptions, AppView, Bundle, ComponentContext, Components, NativeComponent,
};
use serde_json::{json, Value};

use super::{
    parse_font_scale, target, Claim, BUNDLE, CAPABILITIES, FONT_SCALE, PANEL_APP_ID, SURFACE,
    SURFACE_HOST, SURFACE_NUMBER, SURFACE_VISIBLE,
};
use crate::panel_host;

thread_local! {
    static SURFACE_VIEW: RefCell<(u64, Weak<AppView>)> = const { RefCell::new((0, Weak::new())) };
}

pub(super) fn register() {
    nsh_platform_windows::set_ui_sets(vec![
        nsh_base::registry(),
        aleph_panel_ui::__nsh_native_module(),
    ]);
    nsh_platform_windows::set_components(register_components);
}

#[cfg(feature = "packaged-tsx-panel")]
pub(super) fn register_packaged_ui_sets() {
    nsh_platform_windows::set_ui_sets(vec![
        nsh_base::registry(),
        crate::__nsh_native_module(),
        aleph_panel_ui::__nsh_native_module(),
    ]);
}

pub(crate) fn register_components(components: &Components) {
    components.register(SURFACE, Rc::new(make_surface));
}

fn make_surface(context: ComponentContext) -> Box<dyn NativeComponent> {
    let Some(claim) = Claim::acquire() else {
        context.emit(
            "refused",
            json!({ "reason": "another Panel surface is live" }),
        );
        return Box::new(RefusedSurface);
    };
    let channel = HostChannel::default();
    let autostart = context.clone();
    let chrome = Arc::<Mutex<super::WindowChrome>>::default();
    super::bind_window_chrome(&channel, chrome.clone());
    let window_scheme = context.clone();
    super::bind_window_scheme(&channel, move |data| {
        window_scheme.emit(super::WINDOW_SCHEME, data)
    });
    let view = match AppView::new(
        Some(context.initial_parent_window()),
        AppOptions {
            app_id: PANEL_APP_ID.to_owned(),
            host: channel.clone(),
            ..AppOptions::default()
        },
    ) {
        Ok(view) => view,
        Err(error) => {
            eprintln!("NSH TSX Panel child window refused: {error}");
            context.emit("refused", json!({ "reason": "Panel window unavailable" }));
            return Box::new(RefusedSurface);
        }
    };
    Box::new(PanelSurface {
        view,
        channel,
        chrome,
        context,
        host: None,
        target: None,
        autostart,
        _claim: claim,
    })
}

struct PanelSurface {
    view: Rc<AppView>,
    channel: HostChannel,
    chrome: Arc<Mutex<super::WindowChrome>>,
    context: ComponentContext,
    host: Option<Rc<panel_host::Handle>>,
    target: Option<panel_host::Target>,
    autostart: ComponentContext,
    _claim: Claim,
}

impl PanelSurface {
    fn mount(&mut self, target: panel_host::Target) {
        let surface_number = SURFACE_NUMBER.fetch_add(1, Ordering::Relaxed) + 1;
        let context = self.context.clone();
        self.channel.handle(FONT_SCALE, move |call| {
            handle_font_scale(&context, surface_number, call)
        });
        match panel_host::Handle::start(
            self.channel.clone(),
            target,
            SURFACE_VISIBLE.get(),
            false,
            Arc::default(),
            || {},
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
        SURFACE_HOST.with_borrow_mut(|slot| *slot = Weak::new());
        drop(self.host.take());
        self.view.stop();
        self.channel.remove_handler(FONT_SCALE);
        SURFACE_VIEW.with_borrow_mut(|slot| *slot = (0, Weak::new()));
    }
}

impl NativeComponent for PanelSurface {
    fn window(&self) -> Option<HWND> {
        Some(self.view.hwnd())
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
        // NSH creates and drops native components on their window's UI thread.
        let _ = unsafe { DestroyWindow(self.view.hwnd()) };
    }
}

fn handle_font_scale(context: &ComponentContext, surface_number: u64, call: HostCall) {
    let scale = match parse_font_scale(call.data()) {
        Ok(scale) => scale,
        Err(message) => return call.reject(message),
    };
    context.dispatch_to_ui(move || {
        let view = SURFACE_VIEW.with_borrow(|(live, view)| {
            (*live == surface_number).then(|| view.upgrade()).flatten()
        });
        if let Some(view) = view {
            view.set_font_scale(scale);
        }
    });
    call.resolve(Value::Null);
}

struct RefusedSurface;

impl NativeComponent for RefusedSurface {
    fn set_prop(&mut self, _name: &str, _value: Option<&Value>) {}
}
