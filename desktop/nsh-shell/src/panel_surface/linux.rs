//! GTK adapter for the native TSX Panel.

use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use nsh_engine::{HostCall, HostChannel};
use nsh_platform_linux::gtk4::{self as gtk, glib, prelude::*};
pub(super) use nsh_platform_linux::AppView;
use nsh_platform_linux::{AppOptions, Bundle, ComponentContext, Components, NativeComponent};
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
    nsh_platform_linux::set_ui_sets(vec![
        nsh_base::registry(),
        aleph_panel_ui::__nsh_native_module(),
    ]);
    nsh_platform_linux::set_components(register_components);
}

#[cfg(feature = "packaged-tsx-panel")]
pub(super) fn register_packaged_ui_sets() {
    nsh_platform_linux::set_ui_sets(vec![
        nsh_base::registry(),
        crate::__nsh_native_module(),
        aleph_panel_ui::__nsh_native_module(),
    ]);
}

pub(crate) fn register_components(components: &Components) {
    // Packaged runners and explicit renderer overrides may bypass main().
    // Do not ask GTK for backdrop downloads unless Vulkan is disabled.
    if std::env::var("GDK_DISABLE").as_deref() != Ok("vulkan") {
        aleph_panel_ui::block_backdrop_sampling();
    }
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
    let channel = HostChannel::default();
    let autostart = context.clone();
    let chrome = Arc::<Mutex<super::WindowChrome>>::default();
    super::bind_window_chrome(&channel, chrome.clone());
    let window_scheme = context.clone();
    super::bind_window_scheme(&channel, move |data| {
        window_scheme.emit(super::WINDOW_SCHEME, data)
    });
    let view = AppView::new(AppOptions {
        app_id: PANEL_APP_ID.to_owned(),
        host: channel.clone(),
        ..AppOptions::default()
    });
    Box::new(PanelSurface {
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
        self.channel.handle(FONT_SCALE, move |call| {
            handle_font_scale(surface_number, call)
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

pub(super) fn family_available(view: &AppView, family: &str) -> Option<bool> {
    resolve_family(&view.widget().pango_context(), family)
}

#[cfg(test)]
#[test]
#[ignore = "requires GTK display and JetBrainsMono Nerd Font with its NF alias"]
fn pango_distinguishes_installed_aliases_from_font_substitution() {
    gtk::init().unwrap();
    let context = gtk::Label::new(None).pango_context();
    for name in [
        "JetBrainsMono Nerd Font",
        "JetBrainsMono NF",
        "jetbrainsmono nf",
    ] {
        assert_eq!(resolve_family(&context, name), Some(true), "{name}");
    }
    assert_eq!(
        resolve_family(&context, "Aleph Missing Font 6BF40"),
        Some(false)
    );
}

fn resolve_family(context: &gtk::pango::Context, family: &str) -> Option<bool> {
    let mut description = gtk::pango::FontDescription::new();
    description.set_family(family);
    description
        .set_absolute_size(f64::from(super::CHAT_BODY_POINTS) * f64::from(gtk::pango::SCALE));
    let font = context.load_font(&description)?;
    let resolved = font.describe().family()?;
    let requested = family.to_lowercase();
    Some(resolved.to_lowercase() == requested || has_family_alias(&font, &requested))
}

// Inspect the exact face Pango selected. A second font search could substitute a
// different face, and running fc-match would block the GTK thread on a process.
fn has_family_alias(font: &gtk::pango::Font, requested: &str) -> bool {
    use glib::translate::FromGlib;
    use std::ffi::{c_int, c_void, CStr};

    #[link(name = "pangoft2-1.0")]
    unsafe extern "C" {
        fn pango_fc_font_get_type() -> glib::ffi::GType;
        fn pango_fc_font_get_pattern(font: *mut gtk::pango::ffi::PangoFont) -> *const c_void;
    }
    #[link(name = "fontconfig")]
    unsafe extern "C" {
        fn FcPatternGetString(
            pattern: *const c_void,
            field: *const std::ffi::c_char,
            index: c_int,
            out: *mut *mut u8,
        ) -> c_int;
    }
    // SAFETY: check the GType before casting. The immutable pattern and its
    // NUL-terminated family strings are borrowed only while font is alive.
    unsafe {
        if !font
            .type_()
            .is_a(glib::Type::from_glib(pango_fc_font_get_type()))
        {
            return false;
        }
        let pattern = pango_fc_font_get_pattern(font.as_ptr());
        if pattern.is_null() {
            return false;
        }
        for index in 0..=c_int::MAX {
            let mut name = std::ptr::null_mut();
            if FcPatternGetString(pattern, c"family".as_ptr(), index, &mut name) != 0
                || name.is_null()
            {
                break;
            }
            if CStr::from_ptr(name.cast())
                .to_str()
                .is_ok_and(|s| s.to_lowercase() == requested)
            {
                return true;
            }
        }
    }
    false
}

fn handle_font_scale(surface_number: u64, call: HostCall) {
    glib::idle_add_once(move || {
        let view = SURFACE_VIEW.with_borrow(|(live, view)| {
            (*live == surface_number).then(|| view.upgrade()).flatten()
        });
        finish_font_call(view.as_deref(), call);
    });
}

struct PanelSurface {
    view: Rc<AppView>,
    channel: HostChannel,
    chrome: Arc<Mutex<super::WindowChrome>>,
    host: Option<Rc<panel_host::Handle>>,
    target: Option<panel_host::Target>,
    autostart: ComponentContext,
    _claim: Claim,
}

impl NativeComponent for PanelSurface {
    fn widget(&self) -> gtk::Widget {
        self.view.widget()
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

struct RefusedSurface(gtk::Box);

impl NativeComponent for RefusedSurface {
    fn widget(&self) -> gtk::Widget {
        self.0.clone().upcast()
    }

    fn set_prop(&mut self, _name: &str, _value: Option<&Value>) {}
}
