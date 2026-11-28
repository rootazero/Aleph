//! GTK adapter for the native TSX Panel.

use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::sync::atomic::Ordering;
use std::sync::Arc;

use nsh_engine::{HostCall, HostChannel};
use nsh_platform_linux::gtk4::{self as gtk, glib, prelude::*};
use nsh_platform_linux::{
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
    nsh_platform_linux::set_ui_sets(vec![
        nsh_base::registry(),
        aleph_panel_ui::__nsh_native_module(),
    ]);
    nsh_platform_linux::set_components(register_components);
}

fn register_components(components: &Components) {
    components.register(SURFACE, Rc::new(make_surface));
}

fn make_surface(context: ComponentContext) -> Box<dyn NativeComponent> {
    let Some(claim) = Claim::acquire() else {
        eprintln!("NSH TSX Panel refused a second surface");
        context.emit(
            "refused",
            json!({ "reason": "another Panel surface is live" }),
        );
        return Box::new(RefusedSurface(gtk::Box::new(gtk::Orientation::Vertical, 0)));
    };
    let surface_number = SURFACE_NUMBER.fetch_add(1, Ordering::Relaxed) + 1;
    let channel = HostChannel::default();
    channel.handle(FONT_SCALE, move |call| {
        handle_font_scale(surface_number, call)
    });
    let host = match panel_host::Handle::start(
        channel.clone(),
        target(),
        SURFACE_VISIBLE.get(),
        false,
        Arc::default(),
        || {},
    ) {
        Ok(host) => Some(Rc::new(host)),
        Err(error) => {
            eprintln!("NSH TSX Panel host refused to start: {error}");
            None
        }
    };
    if let Some(host) = &host {
        SURFACE_HOST.with_borrow_mut(|slot| *slot = Rc::downgrade(host));
    }
    let view = AppView::new(AppOptions {
        app_id: PANEL_APP_ID.to_owned(),
        host: channel.clone(),
        ..AppOptions::default()
    });
    SURFACE_VIEW.with_borrow_mut(|slot| *slot = (surface_number, Rc::downgrade(&view)));
    match Bundle::source(BUNDLE.to_owned()).with_capabilities_json(Some(CAPABILITIES)) {
        Ok(bundle) => view.load(bundle.with_app_id(Some(PANEL_APP_ID)).into()),
        Err(error) => eprintln!("NSH TSX Panel bundle refused: {error}"),
    }
    Box::new(PanelSurface {
        view,
        channel,
        host,
        _claim: claim,
    })
}

fn handle_font_scale(surface_number: u64, call: HostCall) {
    let scale = match parse_font_scale(call.data()) {
        Ok(scale) => scale,
        Err(message) => return call.reject(message),
    };
    glib::idle_add_once(move || {
        let view = SURFACE_VIEW.with_borrow(|(live, view)| {
            (*live == surface_number).then(|| view.upgrade()).flatten()
        });
        if let Some(view) = view {
            view.set_font_scale(scale);
        }
    });
    call.resolve(Value::Null);
}

struct PanelSurface {
    view: Rc<AppView>,
    channel: HostChannel,
    host: Option<Rc<panel_host::Handle>>,
    _claim: Claim,
}

impl NativeComponent for PanelSurface {
    fn widget(&self) -> gtk::Widget {
        self.view.widget()
    }

    fn set_prop(&mut self, _name: &str, _value: Option<&Value>) {}
}

impl Drop for PanelSurface {
    fn drop(&mut self) {
        SURFACE_HOST.with_borrow_mut(|slot| *slot = Weak::new());
        drop(self.host.take());
        self.view.stop();
        self.channel.remove_handler(FONT_SCALE);
        SURFACE_VIEW.with_borrow_mut(|slot| *slot = (0, Weak::new()));
    }
}

struct RefusedSurface(gtk::Box);

impl NativeComponent for RefusedSurface {
    fn widget(&self) -> gtk::Widget {
        self.0.clone().upcast()
    }

    fn set_prop(&mut self, _name: &str, _value: Option<&Value>) {}
}
