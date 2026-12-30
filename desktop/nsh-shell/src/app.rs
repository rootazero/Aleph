//! The root component: one main window hosting the canonical Panel. The nsh
//! runner mounts it as nsh.json's `"root"`; the command-line entry mounts the
//! same component after presetting its launch.

use crate::connect_form::{self, Switch, View};
use crate::deep_link::{deep_link_action, DeepLink};
#[cfg(feature = "embedded-core")]
use crate::local_service::{LocalService, ServerPhase};
use crate::shell_host::HostSettings;
use crate::update::offer::{Notice, Offers};
use crate::update::{self, InstallStep, Updater};
use crate::{autostart, credentials, launch, menu, panel_bridge};
use aleph_client::ConnectionTarget;
use nsh_base::theme;
use nsh_core::desktop::{Shortcut, WindowAttributes};
#[cfg(target_os = "macos")]
use nsh_core::element::desktop::set_application_menu;
use nsh_core::element::desktop::{
    current_window, on_reopen, quit, register_global_shortcut, restart, set_tray, tray,
    window as app_window, WindowRef,
};
use nsh_core::geometry::Size;
use nsh_core::notifications::{Notification, NotificationPress};
#[cfg(feature = "embedded-core")]
use nsh_core::prelude::Signal;
use nsh_core::prelude::{
    background, blocking, cleanup, component, dynamic, element_ref, next_notification_press,
    next_url_scheme_open, open_url, px, request_notification_permission, show_notification, signal,
    spawn, text, view, web_view, AnyElement, Element, IntoElement, ParentElement, Styled,
    WebNavigation,
};
#[cfg(feature = "embedded-core")]
use nsh_core::prelude::{when, Interactive};
use nsh_updater::Available;
use std::cell::RefCell;
use std::io::Write;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Instant;

// Caption buttons (up to about 138 points on Windows and 136 on Linux), both
// Panel clusters, and their gaps need about 250 points. A 320-point window
// leaves room for one more title band button.
const MIN_WINDOW_WIDTH: f32 = 320.0;
const MIN_WINDOW_HEIGHT: f32 = 240.0;

// This single-window debug trace is not a Chat or Artifacts projection.
static LAST_QA_EVENT: Mutex<Option<serde_json::Value>> = Mutex::new(None);

/// The last QA event the Panel reported, taken once the app has stopped.
pub(crate) fn take_last_qa_event() -> Option<serde_json::Value> {
    LAST_QA_EVENT
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .take()
}

/// The script injected before the Panel's content: the shell bridge, then
/// the QA driver in a QA run.
fn injected_script(launch: &launch::Launch, bridge_prefix: &str) -> String {
    let bootstrap = panel_bridge::bootstrap(&launch.settings.url, bridge_prefix);
    let (Some(qa), Some(nonce)) = (&launch.qa, &launch.settings.qa_nonce) else {
        return bootstrap;
    };
    let driver = include_str!("../../../qa/nsh_panel_driver.js");
    let options = serde_json::json!({"nonce": nonce, "qa_run_id": qa.run_id,
        "message": qa.message});
    format!(
        "{bootstrap}\n{driver}\ninstallAlephPanelQa({options}, event => window.nsh.postMessage(JSON.stringify(event)));"
    )
}

#[component]
pub fn App() -> impl IntoElement {
    shell_window(Vec::new())
}

/// Mount the native root with selections supplied by the private launcher.
pub fn app_with_private_enrollment(
    selections: Vec<crate::shell_operator::NativeEnrollmentSelection>,
) -> nsh_core::element::Root {
    use nsh_core::element::{
        AnyValue, Children, Component, NoEvent, PropError, PropSpec, Props, Root, Scope, Slot,
        TsTypes,
    };
    use std::sync::Arc;

    #[derive(Clone, Default)]
    struct PrivateProps(Arc<[crate::shell_operator::NativeEnrollmentSelection]>);

    impl PartialEq for PrivateProps {
        fn eq(&self, other: &Self) -> bool {
            Arc::ptr_eq(&self.0, &other.0)
        }
    }

    impl Props for PrivateProps {
        // This component has no property that a web or JS host can decode.
        fn spec(_: &mut TsTypes) -> Vec<PropSpec> {
            Vec::new()
        }

        fn initial() -> Self {
            Self::default()
        }

        fn set(&mut self, name: &str, _: Option<AnyValue>) -> Result<bool, PropError> {
            Err(PropError(format!("unknown prop `{name}`")))
        }

        fn set_slot(&mut self, _: &str, _: Option<Slot>) -> bool {
            false
        }

        fn set_children(&mut self, _: Children) -> bool {
            false
        }
    }

    struct PrivateRoot;

    impl Component for PrivateRoot {
        type Props = PrivateProps;
        type Event = NoEvent;

        fn view(props: Self::Props, _: Scope<Self::Event>) -> impl IntoElement {
            shell_window(props.0.to_vec())
        }
    }

    let props = PrivateProps(selections.into());
    Root::new::<PrivateRoot>(move || props.clone())
        .app_id(crate::shell_host::APP_ID)
        .url_schemes(["aleph"])
}

fn shell_window(
    selections: Vec<crate::shell_operator::NativeEnrollmentSelection>,
) -> impl IntoElement {
    #[cfg(feature = "packaged-tsx-panel")]
    crate::panel_surface::activate_packaged();
    let launch = launch::current();
    let selections = if launch.qa.is_none() {
        selections
    } else {
        Vec::new()
    };
    let restore_bounds = launch
        .qa
        .as_ref()
        .is_none_or(|qa| qa.window_data_dir.is_some());
    let mut attributes = WindowAttributes::default();
    #[cfg(feature = "tsx-panel")]
    if crate::panel_surface::registered() && launch.qa.is_none() {
        attributes.title_bar = Some(crate::panel_surface::title_bar());
    }
    attributes.min_size = Some(Some(Size::new(px(MIN_WINDOW_WIDTH), px(MIN_WINDOW_HEIGHT))));
    // Route the close button through hide so the mounted Panel keeps its session.
    attributes.close_on_press = Some(false);
    app_window()
        .id("main")
        .title("Aleph")
        .default_size(Size::new(px(1180.0), px(800.0)))
        .restore_bounds(restore_bounds)
        .attributes(attributes)
        .content(move || window_content(launch.clone(), selections.clone()))
}

fn window_content(
    launch: launch::Launch,
    selections: Vec<crate::shell_operator::NativeEnrollmentSelection>,
) -> impl IntoElement {
    #[cfg(all(feature = "embedded-core", feature = "tsx-panel"))]
    let desktop_ipc = crate::panel_surface::uses_bundled_gateway() && !crate::cli::http_gateway();
    #[cfg(all(
        feature = "embedded-core",
        feature = "tsx-panel",
        any(target_os = "linux", target_os = "macos", windows)
    ))]
    let (menu_sender, mut menu_receiver) = tokio::sync::mpsc::channel(1);
    let switch = Switch {
        view: signal(connect_form::initial_view(
            &launch.settings.target,
            launch.rejected_address.clone(),
            crate::host_locale(),
        )),
        request: signal(0),
        operation: signal(false),
        home: std::env::home_dir(),
        #[cfg(feature = "embedded-core")]
        service: LocalService::bundled(
            {
                use crate::local_service::BundledMode;
                #[cfg(all(any(unix, windows), feature = "tsx-panel"))]
                let mode = if desktop_ipc {
                    BundledMode::DesktopIpc(crate::panel_host::hello())
                } else {
                    BundledMode::Http
                };
                #[cfg(not(all(any(unix, windows), feature = "tsx-panel")))]
                let mode = BundledMode::Http;
                mode
            },
            #[cfg(all(
                feature = "embedded-core",
                feature = "tsx-panel",
                any(target_os = "linux", target_os = "macos", windows)
            ))]
            ((desktop_ipc || crate::cli::http_gateway())
                && launch.qa.is_none()
                && selections.is_empty()
                && launch.settings.target == ConnectionTarget::Local)
                .then_some(menu_sender),
        ),
        #[cfg(feature = "embedded-core")]
        start_bundled: {
            #[cfg(feature = "tsx-panel")]
            {
                !crate::panel_surface::registered() || desktop_ipc || crate::cli::http_gateway()
            }
            #[cfg(not(feature = "tsx-panel"))]
            {
                true
            }
        },
    };
    #[cfg(all(
        feature = "tsx-panel",
        feature = "embedded-core",
        any(target_os = "linux", target_os = "macos")
    ))]
    crate::panel_surface::install_local_service(switch.service.clone());
    let window = current_window();
    let observed = window.clone();
    let visibility =
        crate::shell_operator::menu_visibility(move || observed.state().map(|state| state.visible));
    #[cfg(feature = "tsx-panel")]
    if crate::panel_surface::registered() {
        nsh_core::element::effect(move || {
            if let Some(visible) = visibility.get() {
                crate::panel_surface::set_voice_visible(visible);
            }
        });
    }
    let authority_window = window.clone();
    let offers = Rc::new(RefCell::new(selections));
    let closing = offers.clone();
    let hide_window = window.clone();
    let hide = move || {
        crate::shell_operator::active_menu(&mut closing.borrow_mut(), false, Some(false));
        #[cfg(feature = "tsx-panel")]
        crate::panel_surface::set_voice_visible(false);
        hide_window.hide();
    };
    let close = hide.clone();
    window.on_close_press(move |_| close());
    let shortcut_window = window.clone();
    let bridge_window = window.clone();
    let show = move || {
        #[cfg(feature = "tsx-panel")]
        crate::panel_surface::set_voice_visible(true);
        window.show();
        window.focus();
    };
    let reopen = show.clone();
    on_reopen(reopen);
    let connect = {
        let switch = switch.clone();
        let show = show.clone();
        move || {
            switch.open_form();
            show();
        }
    };
    // A QA run checks the window it was given, not the update feed.
    let updates = launch
        .qa
        .is_none()
        .then(Updater::current)
        .flatten()
        .map(|updater| Updates::new(updater, switch.clone()));
    let open_in_browser = {
        let switch = switch.clone();
        move || {
            let target = switch.current_target();
            #[cfg(feature = "tsx-panel")]
            let url = if crate::panel_surface::registered() && target == ConnectionTarget::Local {
                let Some(origin) = crate::panel_host::active_local_browser_origin() else {
                    notify(
                        "aleph.browser-unavailable",
                        aleph_i18n::native::browser_unavailable(crate::host_locale()),
                        aleph_i18n::native::listener_required(crate::host_locale()),
                    );
                    return;
                };
                format!("{origin}/")
            } else {
                target.panel_url()
            };
            #[cfg(not(feature = "tsx-panel"))]
            let url = target.panel_url();
            let opened = open_url(url);
            spawn(async move {
                if !opened.await {
                    eprintln!("could not open the Panel in the browser");
                }
            });
        }
    };
    let quit_and_stop = {
        let switch = switch.clone();
        let qa = launch.qa.is_some();
        move || quit_and_stop(&switch, qa)
    };
    let commands = menu::Commands {
        locale: crate::host_locale(),
        show: Rc::new(show.clone()),
        open_in_browser: Rc::new(open_in_browser),
        connect: Rc::new(connect),
        check_for_updates: updates
            .clone()
            .map(|updates| -> menu::Command { Rc::new(move || updates.check(true)) }),
        reload: Rc::new(panel_bridge::reload_current_panel),
        enable_notifications: Rc::new(|| {
            let permission = request_notification_permission();
            spawn(async move {
                eprintln!("NSH notification permission: {:?}", permission.await);
            });
        }),
        quit_and_stop: Rc::new(quit_and_stop),
    };
    let install_menus = move |shell_authority: Option<nsh_core::element::desktop::MenuItem>| {
        #[cfg(target_os = "macos")]
        set_application_menu(commands.menu_bar(shell_authority.clone()));
        set_tray(
            tray()
                .icon(nsh_core::prelude::asset!("aleph-tray.png"))
                .tooltip("Aleph")
                .menu(commands.tray(shell_authority)),
        );
    };
    let revision = signal(0_u64);
    let refresh = move || {
        if let Some(value) = revision.try_get() {
            revision.try_set(value.wrapping_add(1));
        }
    };
    for selection in offers.borrow().iter() {
        selection.watch(refresh);
    }
    let current = offers.clone();
    nsh_core::prelude::cleanup(move || {
        for old in current.take() {
            old.retire();
        }
    });
    let publish = {
        let incoming = offers.clone();
        move |group: Vec<crate::shell_operator::NativeEnrollmentSelection>| {
            if let Some(first) = group.first() {
                first.watch(refresh);
            }
            for old in incoming.replace(group) {
                old.retire();
            }
            refresh();
        }
    };
    #[cfg(all(
        feature = "embedded-core",
        feature = "tsx-panel",
        any(target_os = "linux", target_os = "macos", windows)
    ))]
    let (deliver, service) = (publish.clone(), switch.service.clone());
    #[cfg(all(
        feature = "embedded-core",
        feature = "tsx-panel",
        any(target_os = "linux", target_os = "macos", windows)
    ))]
    spawn(async move {
        while let Some(group) = menu_receiver.recv().await {
            let owner = group.first().and_then(|first| first.launch_token());
            deliver(group);
            if let Some(owner) = owner {
                service.watch_launch(owner).await;
                refresh();
            }
        }
    });
    let active_view = switch.view;
    let enrollment_offers = offers.clone();
    let enrollment_window = authority_window.clone();
    crate::shell_operator::listen_enrollment(
        move || enrollment_offers.borrow().clone(),
        move || {
            matches!(
                active_view.get(),
                View::Panel {
                    target: ConnectionTarget::Local
                }
            ) && enrollment_window.state().is_some_and(|state| state.visible)
        },
        publish.clone(),
        refresh,
    );
    let window_owner = nsh_core::element::reactive::Owner::current();
    nsh_core::element::effect(move || {
        revision.get();
        let local = matches!(
            active_view.get(),
            View::Starting
                | View::Panel {
                    target: ConnectionTarget::Local
                }
        );
        let visible = visibility.get();
        if !crate::shell_operator::active_menu(&mut offers.borrow_mut(), local, visible) {
            install_menus(None);
            return;
        }
        let group = offers.borrow();
        let owner = authority_window.clone();
        install_menus(crate::shell_operator::menu(
            crate::host_locale(),
            window_owner,
            &group,
            publish.clone(),
            refresh,
            move || owner.state().is_some_and(|state| state.visible),
        ));
    });
    #[cfg(all(target_os = "macos", feature = "embedded-core"))]
    if launch.qa.is_none() {
        crate::perm_monitor::start(switch.service.clone(), switch.home.clone());
    }
    listen_for_intents(show.clone(), updates.clone());
    if let Some(updates) = updates {
        updates.schedule();
    }
    let hotkey = std::env::var("ALEPH_SHELL_HOTKEY").unwrap_or_else(|_| "mod+shift+a".into());
    if hotkey == "disabled" {
        eprintln!("NSH summon hotkey disabled");
    } else if let Err(error) = Shortcut::parse(&hotkey, true) {
        eprintln!("NSH summon hotkey invalid: {error}");
    } else {
        let registration = register_global_shortcut(&hotkey, move || {
            if shortcut_window
                .state()
                .is_some_and(|state| state.visible && state.focused)
            {
                hide();
            } else {
                show();
            }
        });
        spawn(async move {
            if registration.await {
                eprintln!("NSH summon hotkey registered");
            } else {
                eprintln!("NSH summon hotkey refused");
            }
        });
    }
    // A QA run shows its isolated endpoint as it is: no probe, no form.
    if launch.qa.is_some() {
        return panel(&launch, bridge_window);
    }
    let content = view().flex_1();
    match switch.view.get_untracked() {
        View::Starting => {
            #[cfg(feature = "embedded-core")]
            switch.start_local();
        }
        View::Checking => switch.probe_startup(launch.settings.target.clone()),
        _ => {}
    }
    let shown = switch.view;
    content
        .child(dynamic(move || match shown.get() {
            View::Starting => local(&switch, bridge_window.clone()),
            View::Checking => status_screen()
                .child(muted(aleph_i18n::native::connecting(crate::host_locale())))
                .into_element(),
            View::Connect {
                address,
                error,
                back,
            } => connect_form::form(address, error, back.map(|view| *view), switch.clone()),
            View::Panel { target } => match HostSettings::for_target(target, None) {
                Ok(settings) => panel(
                    &launch::Launch {
                        settings,
                        qa: None,
                        rejected_address: None,
                    },
                    bridge_window.clone(),
                ),
                Err(error) => connect_form::form(String::new(), Some(error), None, switch.clone()),
            },
        }))
        .into_element()
}

/// Quits; when the window shows this computer's server, stops it first. A
/// QA run's server is not the bundled one, so a QA run only quits.
fn quit_and_stop(switch: &Switch, qa: bool) {
    if !switch.begin_operation() {
        return;
    }
    let switch = switch.clone();
    spawn(async move {
        #[cfg(feature = "embedded-core")]
        let stopped = if qa {
            Ok(())
        } else {
            switch.stop_local().await
        };
        #[cfg(feature = "embedded-core")]
        if let Err(error) = stopped {
            switch.operation.set(false);
            eprintln!("cannot quit and stop Aleph: {error}");
            notify(
                "aleph.local-stop",
                aleph_i18n::native::stop_failed(crate::host_locale()),
                error,
            );
            return;
        }
        let _ = (switch, qa);
        #[cfg(feature = "tsx-panel")]
        crate::panel_surface::set_voice_visible(false);
        quit();
    });
}

fn notification_body_id(press: NotificationPress) -> Option<String> {
    // No Aleph notification declares buttons. Only a body press may install an update.
    press.action.is_none().then_some(press.id)
}

/// The links and notification presses the app receives. nsh holds one
/// waiter for each, so this is the app's only listener; it routes each to
/// the Panel shown now or to the updater.
fn listen_for_intents(show: impl Fn() + 'static, updates: Option<Updates>) {
    spawn(async move {
        let mut next_url = next_url_scheme_open();
        let mut next_press = next_notification_press();
        loop {
            tokio::select! {
                // nsh keeps the links that came before this listener, the
                // one that launched the app included.
                url = &mut next_url => {
                    if deep_link_action(&url) == Some(DeepLink::Open) {
                        show();
                        panel_bridge::open_chat_in_current_panel();
                    }
                    next_url = next_url_scheme_open();
                }
                press = &mut next_press => {
                    next_press = next_notification_press();
                    let Some(id) = notification_body_id(press) else {
                        continue;
                    };
                    if id == panel_bridge::CHAT_NOTIFICATION {
                        show();
                        panel_bridge::open_chat_in_current_panel();
                    } else if let Some(updates) = &updates {
                        let revision = updates.offers.borrow().notification_revision(&id);
                        if let Some(revision) = revision {
                            updates.install(revision);
                        }
                    }
                }
            }
        }
    });
}

/// The app's updates: a check 90 s after launch and every 6 h after, and on
/// demand from the tray. A notification offers what a check finds; pressing
/// it installs that version and restarts.
#[derive(Clone)]
struct Updates {
    updater: Updater,
    switch: Switch,
    offers: Rc<RefCell<Offers>>,
    #[cfg(feature = "tsx-panel")]
    status: tokio::sync::watch::Sender<serde_json::Value>,
}

enum InstallFailure {
    Switching,
    Other(String),
}

impl InstallFailure {
    fn diagnostic(&self) -> &str {
        match self {
            Self::Switching => "connection switch in progress",
            Self::Other(detail) => detail,
        }
    }

    fn notification(&self, locale: aleph_i18n::Locale) -> String {
        match self {
            Self::Switching => aleph_i18n::native::switching(locale),
            Self::Other(detail) => detail.clone(),
        }
    }
}

impl Updates {
    fn new(updater: Updater, switch: Switch) -> Self {
        #[cfg(feature = "tsx-panel")]
        let (bridge, status, mut requests) = crate::panel_host::UpdateBridge::channel();
        let updates = Self {
            updater,
            switch,
            offers: Rc::default(),
            #[cfg(feature = "tsx-panel")]
            status,
        };
        #[cfg(feature = "tsx-panel")]
        {
            crate::panel_surface::install_update_bridge(bridge);
            let window = updates.clone();
            spawn(async move {
                while let Some(request) = requests.recv().await {
                    request.apply(|revision| {
                        window
                            .install(revision)
                            .then(|| window.status.borrow().clone())
                    });
                }
            });
        }
        updates
    }

    fn publish(&self) {
        #[cfg(feature = "tsx-panel")]
        {
            let status = self.offers.borrow().status();
            if *self.status.borrow() != status {
                self.status.send_replace(status);
            }
        }
    }

    fn schedule(&self) {
        let updates = self.clone();
        let launched = Instant::now();
        spawn(async move {
            let mut last_check = None;
            loop {
                let delay = update::next_check_delay(launched.elapsed(), last_check);
                let _ = background(tokio::time::sleep(delay)).await;
                last_check = Some(launched.elapsed());
                updates.run_check(false).await;
            }
        });
    }

    /// Checks now. `asked`: the user asked, so say what came of it even when
    /// there is nothing new.
    fn check(&self, asked: bool) {
        let updates = self.clone();
        spawn(async move { updates.run_check(asked).await });
    }

    async fn run_check(&self, asked: bool) {
        if !self.offers.borrow_mut().begin_check(asked) {
            return;
        }
        let updater = self.updater.clone();
        let result = background(async move { updater.check().await })
            .await
            .unwrap_or_else(|_| Err("the update check stopped".into()));
        if let Err(error) = &result {
            eprintln!("update check failed: {error}");
        }
        let notice = self.offers.borrow_mut().checked(result);
        self.publish();
        match notice {
            Some(Notice::Offer { id, version }) => notify(
                &id,
                aleph_i18n::native::update_offer(crate::host_locale(), &version.to_string()),
                aleph_i18n::native::update_install(crate::host_locale()),
            ),
            Some(Notice::Current) => notify(
                update::NOTIFICATION,
                aleph_i18n::native::up_to_date(crate::host_locale()),
                aleph_i18n::native::version(crate::host_locale(), self.updater.version()),
            ),
            Some(Notice::Error(error)) => notify(
                update::NOTIFICATION,
                aleph_i18n::native::check_failed(crate::host_locale()),
                error,
            ),
            None => {}
        }
    }

    fn install(&self, revision: u32) -> bool {
        let Some(available) = self.offers.borrow_mut().begin_install(revision) else {
            return false;
        };
        self.publish();
        let updates = self.clone();
        spawn(async move {
            if let Err(error) = updates.run_install(available).await {
                updates.offers.borrow_mut().failed();
                updates.publish();
                eprintln!("update failed: {}", error.diagnostic());
                notify(
                    update::NOTIFICATION,
                    aleph_i18n::native::update_failed(crate::host_locale()),
                    error.notification(crate::host_locale()),
                );
            }
        });
        true
    }

    /// Downloads and verifies while the app and its server keep running;
    /// only the swap itself waits for the server to stop. A failed swap
    /// leaves the installed app as it was and starts the server again.
    async fn run_install(&self, available: Arc<Available>) -> Result<(), InstallFailure> {
        notify(
            update::NOTIFICATION,
            aleph_i18n::native::updating(crate::host_locale(), &available.version.to_string()),
            aleph_i18n::native::restart(crate::host_locale()),
        );
        let updater = self.updater.clone();
        let mut staged = Some(
            background(async move { updater.prepare(&available).await })
                .await
                .map_err(|_| InstallFailure::Other("the update download stopped".into()))?
                .map_err(InstallFailure::Other)?,
        );
        if !self.switch.begin_operation() {
            return Err(InstallFailure::Switching);
        }
        let result = self.install_staged(&mut staged).await;
        self.switch.operation.set(false);
        result.map_err(InstallFailure::Other)
    }

    async fn install_staged(
        &self,
        staged: &mut Option<nsh_updater::install::Staged>,
    ) -> Result<(), String> {
        let target = self.switch.current_target();
        for step in update::install_plan(&target) {
            match step {
                InstallStep::StopLocalServer => {
                    #[cfg(feature = "embedded-core")]
                    self.switch.stop_local().await?;
                }
                InstallStep::Install => {
                    let staged = staged.take().expect("one install step");
                    let finished = blocking(move || staged.finish())
                        .await
                        .map_err(|_| "the update swap stopped".to_owned())
                        .and_then(|result| result.map_err(|error| error.to_string()));
                    if let Err(error) = finished {
                        self.resume_local_server(&target);
                        return Err(error);
                    }
                }
                InstallStep::Restart => restart(),
            }
        }
        Ok(())
    }

    /// After a failed swap the installed app is unchanged, so its bundled
    /// server, stopped for the swap, starts again.
    fn resume_local_server(&self, target: &ConnectionTarget) {
        #[cfg(feature = "embedded-core")]
        if *target == ConnectionTarget::Local {
            self.switch.service.start();
        }
        #[cfg(not(feature = "embedded-core"))]
        let _ = target;
    }
}

/// Shows a system notification; one the system refuses is only logged.
fn notify(id: &str, title: String, body: String) {
    let shown = show_notification(Notification::new(id, title.clone(), body));
    spawn(async move {
        if !shown.await {
            eprintln!("notification not shown: {title}");
        }
    });
}

/// This computer's server: the bundled one once it is ready, or, in a build
/// without it, whatever already listens on the local port.
fn local(switch: &Switch, window: WindowRef) -> AnyElement {
    let settings = HostSettings::for_target(aleph_client::ConnectionTarget::Local, None)
        .expect("the local target is a loopback HTTP origin");
    let launch = launch::Launch {
        settings,
        qa: None,
        rejected_address: None,
    };
    #[cfg(feature = "embedded-core")]
    if switch.start_bundled {
        return local_panel(switch.service.clone(), switch.operation, move || {
            panel(&launch, window.clone())
        });
    }
    let _ = switch;
    panel(&launch, window)
}

fn status_screen() -> nsh_core::prelude::View {
    view()
        .flex_1()
        .items_center()
        .justify_center()
        .gap_3()
        .p(px(32.0))
        .bg(move || theme().background)
}

fn muted(message: impl Into<String>) -> impl IntoElement {
    text(message.into()).text_color(move || theme().muted_foreground)
}

/// The Panel once the bundled server is ready; until then, its progress or
/// its failure with a retry.
#[cfg(feature = "embedded-core")]
fn local_panel(
    service: LocalService,
    operation: Signal<bool>,
    ready: impl Fn() -> AnyElement + 'static,
) -> AnyElement {
    let initial = service.phase();
    let entered = signal(initial == ServerPhase::Ready);
    let phase = signal(initial);
    let mut changes = service.subscribe();
    let watch_phase = spawn(async move {
        loop {
            let next = changes.borrow_and_update().clone();
            if next == ServerPhase::Ready && !entered.try_set(true) {
                return;
            }
            // The view that owns `phase` is gone after a switch away.
            if !phase.try_set(next) || changes.changed().await.is_err() {
                return;
            }
        }
    });
    cleanup(move || watch_phase.cancel());
    view()
        .flex_1()
        .child(when(move || entered.get(), ready))
        .child(when(
            move || !entered.get() || matches!(phase.get(), ServerPhase::Failed(_)),
            move || {
                let service = service.clone();
                dynamic(move || local_status(phase.get(), &service, operation, entered.get()))
            },
        ))
        .into_element()
}

#[cfg(feature = "embedded-core")]
fn local_status(
    phase: ServerPhase,
    service: &LocalService,
    operation: Signal<bool>,
    panel_mounted: bool,
) -> AnyElement {
    let screen = if panel_mounted {
        view().flex_shrink_0().items_center().p(px(8.0))
    } else {
        status_screen()
    };
    let ServerPhase::Failed(error) = phase else {
        return screen
            .child(muted(aleph_i18n::native::starting(crate::host_locale())))
            .into_element();
    };
    let retry = service.clone();
    let screen = if panel_mounted {
        screen
    } else {
        screen
            .child(
                text(aleph_i18n::native::start_failed(crate::host_locale()))
                    .text_color(move || theme().foreground),
            )
            .child(muted(error))
    };
    screen
        .child(
            view()
                .px(px(20.0))
                .py(px(8.0))
                .rounded(move || theme().radius)
                .bg(move || theme().primary)
                .on_press(move || {
                    if !operation.get_untracked() {
                        retry.start();
                    }
                })
                .child(
                    text(aleph_i18n::native::retry(crate::host_locale()))
                        .text_color(move || theme().primary_foreground),
                ),
        )
        .into_element()
}

/// Mounts the Panel for the current connection target.
fn panel(launch: &launch::Launch, window: WindowRef) -> AnyElement {
    #[cfg(all(
        feature = "tsx-panel",
        any(target_os = "linux", target_os = "macos", target_os = "windows")
    ))]
    if crate::panel_surface::registered() && launch.qa.is_none() {
        let gateway = (crate::cli::http_gateway()
            || matches!(launch.settings.target, ConnectionTarget::Remote(_)))
        .then(|| launch.settings.gateway.clone());
        return crate::panel_surface::render(gateway);
    }
    if launch.qa.is_none() {
        return muted(aleph_i18n::native::native_unavailable(crate::host_locale())).into_element();
    }
    let url = launch.settings.url.clone();
    let bridge_prefix = format!("aleph-shell-v1:{}:", uuid::Uuid::new_v4().simple());
    let script = injected_script(launch, &bridge_prefix);
    let nonce = launch.settings.qa_nonce.clone();
    let qa_run_id = launch
        .qa
        .as_ref()
        .map(|qa| qa.run_id.clone())
        .unwrap_or_default();
    let view = element_ref();
    let credentials =
        credentials::CredentialService::new(&launch.settings.gateway, nonce.as_deref());
    let bridge = panel_bridge::Bridge::start(
        view,
        bridge_prefix,
        window,
        credentials,
        autostart::Reader::new(nonce.as_deref()),
        launch.settings.target.clone(),
    );
    let retiring = bridge.clone();
    cleanup(move || retiring.retire());
    let navigation = bridge.clone();
    let terminated = bridge.clone();
    let panel = web_view(url)
        .flex_1()
        .element_ref(&view)
        .injected_java_script_before_content(script)
        .on_navigation_state_change(move |state: &WebNavigation| navigation.loading(state.loading))
        .on_process_terminated(move |_: &str| terminated.loading(true))
        .on_message(move |raw: &str| {
            if bridge.receive(raw) {
                return;
            }
            let Some(nonce) = nonce.as_deref() else {
                return;
            };
            let Ok(event) = serde_json::from_str::<serde_json::Value>(raw) else {
                return;
            };
            if event["nonce"].as_str() != Some(nonce)
                || event["qa_run_id"].as_str() != Some(qa_run_id.as_str())
            {
                return;
            }
            #[cfg(all(target_os = "macos", debug_assertions))]
            let event = {
                let mut event = event;
                crate::clock::annotate(&mut event);
                event
            };
            println!("ALEPH_PANEL_QA {event}");
            let _ = std::io::stdout().flush();
            let close = event["kind"].as_str() == Some("close-requested");
            *LAST_QA_EVENT
                .lock()
                .unwrap_or_else(|poison| poison.into_inner()) = Some(event);
            if close {
                quit();
            }
        });
    panel.into_element()
}

#[test]
fn notification_body_routes_by_id_and_buttons_are_ignored() {
    let chat = NotificationPress::new(panel_bridge::CHAT_NOTIFICATION, None);
    assert_eq!(
        notification_body_id(chat).as_deref(),
        Some(panel_bridge::CHAT_NOTIFICATION)
    );

    let mut offers = Offers::default();
    assert!(offers.begin_check(false));
    let Some(Notice::Offer { id, .. }) =
        offers.checked(Ok(Some(nsh_updater::Available::default())))
    else {
        panic!("expected an update notification")
    };
    let revision =
        |press| notification_body_id(press).and_then(|id| offers.notification_revision(&id));
    let button = NotificationPress::new(&id, Some("unknown".into()));
    assert_eq!(revision(button), None);
    assert_eq!(revision(NotificationPress::new("stale", None)), None);
    assert!(revision(NotificationPress::new(id, None)).is_some());
}

#[test]
fn i18n_host_install_diagnostic_is_stable_across_locales() {
    let error = InstallFailure::Switching;
    let diagnostic = error.diagnostic().to_owned();
    let en = error.notification(aleph_i18n::Locale::En);
    let zh = error.notification(aleph_i18n::Locale::ZhHans);
    assert_ne!(en, zh);
    assert_eq!(diagnostic, "connection switch in progress");
    assert_eq!(error.diagnostic(), diagnostic);
    let external = InstallFailure::Other("unmodified diagnostic".into());
    assert_eq!(
        external.notification(aleph_i18n::Locale::ZhHans),
        external.diagnostic()
    );
}
