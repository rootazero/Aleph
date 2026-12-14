//! Win32 adapter for the native TSX Panel.

use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use nsh_engine::{HostCall, HostChannel};
use nsh_platform_windows::windows::Win32::Foundation::HWND;
use nsh_platform_windows::windows::Win32::UI::WindowsAndMessaging::DestroyWindow;
pub(super) use nsh_platform_windows::AppView;
use nsh_platform_windows::{AppOptions, Bundle, ComponentContext, Components, NativeComponent};
use serde_json::{json, Value};

use super::{
    finish_font_call, target, Claim, BUNDLE, CAPABILITIES, FONT_SCALE, PANEL_APP_ID, SURFACE,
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

pub(super) fn family_available(_view: &AppView, family: &str) -> Option<bool> {
    system_family_available(family)
}

fn system_family_available(family: &str) -> Option<bool> {
    use nsh_platform_windows::windows::{
        core::{BOOL, HSTRING},
        Win32::Graphics::DirectWrite::{
            DWriteCreateFactory, IDWriteFactory, DWRITE_FACTORY_TYPE_SHARED,
        },
    };

    // Match NSH's DirectWrite system collection before glyph fallback. A failed
    // query leaves the result unverified rather than reporting a missing face.
    let mut collection = None;
    let mut index = 0;
    let mut exists = BOOL(0);
    // SAFETY: the shared factory and collection stay live for the calls. Each
    // out parameter points to a local value of the required type.
    unsafe {
        let factory: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).ok()?;
        factory
            .GetSystemFontCollection(&mut collection, false)
            .ok()?;
        collection?
            .FindFamilyName(&HSTRING::from(family), &mut index, &mut exists)
            .ok()?;
    }
    Some(exists.as_bool())
}

#[cfg(test)]
#[test]
fn directwrite_checks_the_requested_family_before_fallback() {
    assert_eq!(system_family_available("Segoe UI"), Some(true));
    assert_eq!(system_family_available("segoe ui"), Some(true));
    assert_eq!(
        system_family_available("Aleph Missing Font 6BF40"),
        Some(false)
    );
}

fn handle_font_scale(context: &ComponentContext, surface_number: u64, call: HostCall) {
    context.dispatch_to_ui(move || {
        let view = SURFACE_VIEW.with_borrow(|(live, view)| {
            (*live == surface_number).then(|| view.upgrade()).flatten()
        });
        finish_font_call(view.as_deref(), call);
    });
}

struct RefusedSurface;

impl NativeComponent for RefusedSurface {
    fn set_prop(&mut self, _name: &str, _value: Option<&Value>) {}
}
