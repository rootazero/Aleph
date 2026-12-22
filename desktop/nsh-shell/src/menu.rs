//! The app's commands in the tray menu and, on macOS, the menu bar.

#[cfg(target_os = "macos")]
use nsh_core::desktop::MenuRole;
use nsh_core::element::desktop::{quit, MenuItem};
use std::rc::Rc;

pub(crate) type Command = Rc<dyn Fn()>;

/// What the menus can do; [`crate::App`] builds each command.
pub(crate) struct Commands {
    pub(crate) locale: aleph_i18n::Locale,
    pub(crate) show: Command,
    pub(crate) open_in_browser: Command,
    pub(crate) connect: Command,
    /// Present only when the installed app can update itself.
    pub(crate) check_for_updates: Option<Command>,
    pub(crate) reload: Command,
    pub(crate) enable_notifications: Command,
    /// Quits, stopping this computer's server first when the window shows
    /// it. Plain Quit leaves the server running for the other clients.
    pub(crate) quit_and_stop: Command,
}

fn item(label: String, command: &Command) -> MenuItem {
    let command = command.clone();
    MenuItem::new(label).on_select(move || command())
}

impl Commands {
    pub(crate) fn tray(&self, shell_authority: Option<MenuItem>) -> Vec<MenuItem> {
        let mut items = vec![
            item(aleph_i18n::native::show(self.locale), &self.show),
            item(
                aleph_i18n::native::browser(self.locale),
                &self.open_in_browser,
            ),
            item(aleph_i18n::native::server(self.locale), &self.connect),
        ];
        if let Some(check) = &self.check_for_updates {
            items.push(item(aleph_i18n::native::updates(self.locale), check));
        }
        items.extend(shell_authority);
        items.extend([
            item(aleph_i18n::native::reload(self.locale), &self.reload),
            item(
                aleph_i18n::native::notifications(self.locale),
                &self.enable_notifications,
            ),
            MenuItem::separator(),
            MenuItem::new(aleph_i18n::native::quit(self.locale)).on_select(quit),
            item(
                aleph_i18n::native::quit_stop(self.locale),
                &self.quit_and_stop,
            ),
        ]);
        items
    }

    /// The menu bar. Setting one replaces the platform's own, so it carries
    /// the standard app, Edit and Window items too; without Edit the Panel's
    /// text fields lose copy and paste.
    #[cfg(target_os = "macos")]
    pub(crate) fn menu_bar(&self, shell_authority: Option<MenuItem>) -> Vec<MenuItem> {
        let mut app = vec![MenuItem::role(MenuRole::About), MenuItem::separator()];
        if let Some(check) = &self.check_for_updates {
            app.extend([
                item(aleph_i18n::native::updates(self.locale), check),
                MenuItem::separator(),
            ]);
        }
        if let Some(shell_authority) = shell_authority {
            app.extend([shell_authority, MenuItem::separator()]);
        }
        app.extend([
            MenuItem::role(MenuRole::Hide),
            MenuItem::role(MenuRole::HideOthers),
            MenuItem::role(MenuRole::ShowAll),
            MenuItem::separator(),
            item(
                aleph_i18n::native::quit_stop(self.locale),
                &self.quit_and_stop,
            ),
            MenuItem::role(MenuRole::Quit),
        ]);
        let edit = [
            MenuItem::role(MenuRole::Undo),
            MenuItem::role(MenuRole::Redo),
            MenuItem::separator(),
            MenuItem::role(MenuRole::Cut),
            MenuItem::role(MenuRole::Copy),
            MenuItem::role(MenuRole::Paste),
            MenuItem::role(MenuRole::SelectAll),
        ];
        let view = [
            item(aleph_i18n::native::reload(self.locale), &self.reload).shortcut("mod+r"),
            item(
                aleph_i18n::native::browser(self.locale),
                &self.open_in_browser,
            ),
            MenuItem::separator(),
            item(aleph_i18n::native::server(self.locale), &self.connect),
        ];
        // nsh makes the first submenu holding a window role the Window
        // menu macOS fills with its window items, so every window role
        // (full screen included) stays here.
        let window = [
            MenuItem::role(MenuRole::Minimize),
            MenuItem::role(MenuRole::Zoom),
            MenuItem::role(MenuRole::ToggleFullScreen),
            MenuItem::separator(),
            item(aleph_i18n::native::show(self.locale), &self.show),
            MenuItem::role(MenuRole::Close),
        ];
        vec![
            MenuItem::submenu("Aleph", app),
            MenuItem::submenu(aleph_i18n::native::edit(self.locale), edit),
            MenuItem::submenu(aleph_i18n::native::view(self.locale), view),
            MenuItem::submenu(aleph_i18n::native::window(self.locale), window),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn commands() -> Commands {
        let noop: Command = Rc::new(|| {});
        Commands {
            locale: aleph_i18n::Locale::En,
            show: noop.clone(),
            open_in_browser: noop.clone(),
            connect: noop.clone(),
            check_for_updates: None,
            reload: noop.clone(),
            enable_notifications: noop.clone(),
            quit_and_stop: noop,
        }
    }

    #[test]
    fn shell_authority_is_hidden_without_a_native_menu() {
        let commands = commands();
        assert!(!format!("{:?}", commands.tray(None)).contains("Shell Authority"));
        #[cfg(target_os = "macos")]
        assert!(!format!("{:?}", commands.menu_bar(None)).contains("Shell Authority"));
    }

    #[test]
    fn shell_authority_uses_native_tray_and_application_menu() {
        let commands = commands();
        let entry = MenuItem::submenu("Shell Authority", [MenuItem::new("Inspect binding")]);
        let tray = format!("{:?}", commands.tray(Some(entry.clone())));
        assert!(tray.contains("Shell Authority"));
        assert!(tray.contains("Inspect binding"));
        #[cfg(target_os = "macos")]
        {
            let menu = format!("{:?}", commands.menu_bar(Some(entry)));
            assert!(menu.contains("Shell Authority"));
            assert!(menu.contains("Inspect binding"));
        }
    }
}
