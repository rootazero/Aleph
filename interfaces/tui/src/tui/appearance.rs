//! Local appearance I/O and presentation. All preference edits use the shared model.
use super::{app::AppState, theme};
use shared_ui_logic::prefs::{
    native::{AppearanceStore, Snapshot},
    parse_config, AppearancePrefs, Browse, ConfigAction, ConfigError, Edit, Surface, TuiPrefs,
};
use std::path::PathBuf;

#[derive(Debug, Default)]
pub(super) struct AppearanceState {
    pub console: Option<super::console_font::ConsoleFont>,
    pub wake: std::sync::Arc<tokio::sync::Notify>,
    home: Option<PathBuf>,
    prefs: AppearancePrefs,
    warnings: Vec<String>,
    theme_source: &'static str,
    retry_saved_theme: bool,
    font_status: String,
    pub notice: Option<String>,
}

impl AppearanceState {
    fn store(&self) -> Result<AppearanceStore, String> {
        self.home
            .clone()
            .map(AppearanceStore::open)
            .ok_or_else(|| "Aleph home unavailable".into())
    }

    fn read(&self) -> Result<Snapshot, String> {
        self.store()?.snapshot(None).map_err(|e| e.to_string())
    }
}

// Both startup and real typography changes pass through this host boundary.
fn apply_font(state: &mut AppState, prefs: &TuiPrefs) -> String {
    use super::console_font::FontOutcome::*;
    let Some(console) = &mut state.appearance.console else {
        return "Host controlled · set the font in your terminal profile".into();
    };
    match console.apply(
        prefs.family.as_ref().map(|v| v.as_str()),
        prefs.size.map(|v| v.get()),
    ) {
        Applied(actual) => format!("Applied · {actual}"),
        Unsupported(hint) => format!("Host controlled · {hint}"),
        Substituted(actual) => format!("Host substituted · {actual}"),
        Failed(reason) => format!("Not applied · {reason}"),
        Unchanged => "System font · controlled by terminal".into(),
    }
}

pub(super) fn initialize(state: &mut AppState, home: Option<PathBuf>, env: Option<&str>) {
    state.appearance.home = home;
    let mut notices = Vec::new();
    match state.appearance.read() {
        Ok(snapshot) => {
            state.appearance.prefs = snapshot.prefs();
            state.appearance.warnings = snapshot.warnings;
            notices.extend(state.appearance.warnings.iter().cloned());
        }
        Err(error) => notices.push(error),
    }
    let tui = state.appearance.prefs.tui.clone();
    let boot = theme::boot_at(
        state
            .appearance
            .home
            .as_deref()
            .unwrap_or_else(|| std::path::Path::new("")),
        env,
        Some(tui.theme.as_str()),
        theme::supports_truecolor(),
    );
    state.appearance.theme_source = if boot.from_env {
        "ALEPH_TUI_THEME"
    } else {
        "local preferences"
    };
    state.appearance.retry_saved_theme = boot.retry_stored;
    theme::install(boot.palette);
    notices.extend(boot.warnings);
    state.appearance.font_status = apply_font(state, &tui);
    if tui.family.is_some() || tui.size.is_some() {
        notices.push(state.appearance.font_status.clone());
    }
    if !notices.is_empty() {
        state.appearance.notice = Some(notices.join(" · "));
    }
}

pub(super) fn reconcile(state: &mut AppState) {
    match state.appearance.read() {
        Ok(snapshot) => refresh_appearance(state, snapshot),
        Err(error) => state.appearance.notice = Some(error),
    }
}

enum Selection {
    Saved,
    Reload,
    Preview,
}

fn select(state: &mut AppState, name: &str, selection: Selection) -> String {
    let root = state
        .appearance
        .home
        .as_deref()
        .unwrap_or_else(|| std::path::Path::new(""));
    let result = theme::select_at(root, name, theme::supports_truecolor());
    if matches!(selection, Selection::Saved) {
        state.appearance.retry_saved_theme = result.is_err();
    }
    match result {
        Ok(()) => {
            state.appearance.theme_source = match selection {
                Selection::Saved => "local preferences",
                Selection::Preview => "this session only",
                Selection::Reload => state.appearance.theme_source,
            };
            state.invalidate_rendered_lines();
            format!("Theme: {} · applied", theme::current_theme_name())
        }
        Err(error) => format!(
            "Could not load theme {name:?}: {error}. Theme remains {}.",
            theme::current_theme_name()
        ),
    }
}

pub(super) fn refresh_appearance(state: &mut AppState, snapshot: Snapshot) {
    let old = &state.appearance.prefs.tui;
    let typography_changed = old.family != snapshot.tui.family || old.size != snapshot.tui.size;
    let theme_changed = !snapshot.invalid_tui_theme
        && (old.theme != snapshot.tui.theme || state.appearance.retry_saved_theme);
    let mut notices = Vec::new();
    if snapshot.warnings != state.appearance.warnings {
        notices.extend(snapshot.warnings.iter().cloned());
    }
    if typography_changed {
        state.appearance.font_status = apply_font(state, &snapshot.tui);
        notices.push(state.appearance.font_status.clone());
    }
    if theme_changed {
        notices.push(select(state, snapshot.tui.theme.as_str(), Selection::Saved));
    }
    let mut next = snapshot.prefs();
    if snapshot.invalid_tui_theme {
        next.tui.theme = state.appearance.prefs.tui.theme.clone();
    }
    state.appearance.prefs = next;
    state.appearance.warnings = snapshot.warnings;
    if !notices.is_empty() {
        state.appearance.notice = Some(notices.join(" · "));
    }
    update_details(state);
}

pub(super) fn execute_parsed(state: &mut AppState, parsed: Result<ConfigAction, ConfigError>) {
    match parsed {
        Ok(action) => execute_appearance(state, action),
        Err(error) => {
            if state.theme_picker.is_none() {
                browse(state, Browse::Root);
            }
            let message = match error {
                ConfigError::TuiTheme(e) => format!("Could not load theme: {e}"),
                other => format!("Invalid /config: {other}"),
            };
            state.theme_picker.as_mut().unwrap().feedback = Some(message);
        }
    }
}

pub(super) fn execute_appearance(state: &mut AppState, action: ConfigAction) {
    use Surface::{Desktop, Tui};
    let (step, feedback) = match action {
        ConfigAction::Browse(step) => return browse(state, step),
        ConfigAction::ReloadTui => (
            Browse::Palette(Tui),
            select(state, &theme::current_theme_name(), Selection::Reload),
        ),
        ConfigAction::Edit(edit) => {
            let target = edit.target();
            let font = matches!(
                edit,
                Edit::Family { .. }
                    | Edit::DesktopSize { .. }
                    | Edit::TuiSize { .. }
                    | Edit::ResetFont { .. }
            );
            let step = if font {
                Browse::Typography(target)
            } else {
                Browse::Palette(target)
            };
            let what = if font { "font" } else { "theme" };
            let saved = state
                .appearance
                .store()
                .and_then(|s| s.commit(edit.clone()).map_err(|e| e.to_string()));
            let feedback = match saved {
                Ok(snapshot) => {
                    let old = &state.appearance.prefs.tui;
                    let unchanged =
                        snapshot.tui.theme == old.theme && !state.appearance.retry_saved_theme;
                    if target == Tui
                        && font
                        && old.family == snapshot.tui.family
                        && old.size == snapshot.tui.size
                    {
                        // Explicit retries must observe host edits even if the preference is unchanged.
                        state.appearance.font_status = apply_font(state, &snapshot.tui);
                    }
                    let name = snapshot.tui.theme.clone();
                    refresh_appearance(state, snapshot);
                    if target == Desktop {
                        format!("Desktop {what} saved · check Desktop for the result")
                    } else {
                        let outcome = if font {
                            state.appearance.font_status.clone()
                        } else if unchanged {
                            // An explicit selection can supersede an environment override.
                            select(state, name.as_str(), Selection::Saved)
                        } else {
                            state.appearance.notice.clone().unwrap_or_default()
                        };
                        format!("TUI {what} saved · {outcome}")
                    }
                }
                Err(error) if target == Tui && !font => {
                    let name = match &edit {
                        Edit::TuiTheme { value } => value.as_str(),
                        _ => "amber",
                    };
                    let outcome = select(state, name, Selection::Preview);
                    format!("Save failed: {error} · this session only · {outcome}")
                }
                Err(error) => format!("{} {what} save failed: {error}", label(target)),
            };
            (step, feedback)
        }
    };
    browse(state, step);
    state.theme_picker.as_mut().unwrap().feedback = Some(feedback);
}

fn label(target: Surface) -> &'static str {
    match target {
        Surface::Tui => "TUI",
        Surface::Desktop => "Desktop",
    }
}

fn browse(state: &mut AppState, step: Browse) {
    use Browse::*;
    let mut diagnostics = Vec::new();
    let options = |values: &[&str]| values.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
    let names = match step {
        Root => options(&["font", "theme"]),
        Font | Theme => options(&["desktop", "tui"]),
        Typography(_) => options(&["family", "size", "reset"]),
        Family(_) => options(&["system"]),
        Size(_) => std::iter::once("system".to_owned())
            .chain((8..=48).map(|n| n.to_string()))
            .collect(),
        Palette(Surface::Desktop) => options(&[
            "system",
            "light",
            "dark",
            "light sunrise",
            "light cloudLine",
            "light cruising",
            "dark stratosphere",
            "dark karmanLine",
            "dark lowOrbit",
            "dark pleiades",
            "dark orionNebula",
            "dark andromeda",
            "dark edgeOfLight",
            "reset",
        ]),
        Palette(Surface::Tui) => {
            let (mut names, skipped) = theme::available_themes_at(
                state
                    .appearance
                    .home
                    .as_deref()
                    .unwrap_or_else(|| std::path::Path::new("")),
                theme::supports_truecolor(),
            );
            diagnostics = skipped;
            names.push("Reset to Amber".into());
            names
        }
    };
    state.open_theme_picker(names, diagnostics);
    let picker = state.theme_picker.as_mut().unwrap();
    picker.step = step;
    if step != Palette(Surface::Tui) {
        picker.selected = 0;
    }
    update_details(state);
}

fn update_details(state: &mut AppState) {
    let Some(picker) = &mut state.theme_picker else {
        return;
    };
    let appearance = &state.appearance;
    let desktop = &appearance.prefs.desktop;
    let tui = &appearance.prefs.tui;
    picker.details = match picker.step {
        Browse::Root => "Local appearance · select a category".into(),
        Browse::Theme | Browse::Font => "Select a local target · Backspace to go back".into(),
        Browse::Palette(Surface::Tui) => format!("Active {} ({}) · saved {}", theme::current_theme_name(), appearance.theme_source, tui.theme.as_str()),
        Browse::Palette(Surface::Desktop) => format!("Desktop · local preferences: {:?} · light {:?} · dark {:?} · check Desktop for the result", desktop.scheme, desktop.light, desktop.dark),
        Browse::Typography(target) | Browse::Family(target) | Browse::Size(target) => {
            let (family, size, status) = match target {
                Surface::Desktop => (&desktop.family, desktop.size.map_or_else(|| "system".into(), |v| format!("{}×", v.css_value())), "16 px = 1× · check Desktop for the result"),
                Surface::Tui => (&tui.family, tui.size.map_or_else(|| "system".into(), |v| format!("{} px", v.get())), appearance.font_status.as_str()),
            };
            let family = family.as_ref().map_or("system", |v| v.as_str());
            let unit = if target == Surface::Tui { "cell height" } else { "size" };
            format!("{} · local preferences: {family} · {unit} {size} · {status}", label(target))
        }
    };
}

pub(super) fn type_value(state: &mut AppState, text: &str) {
    if let Some(picker) = &mut state.theme_picker {
        if matches!(picker.step, Browse::Family(_) | Browse::Size(_)) {
            picker.input.push_str(text);
            picker.feedback = None;
        }
    }
}

pub(super) fn back(state: &mut AppState) {
    use Browse::*;
    let Some(picker) = &mut state.theme_picker else {
        return;
    };
    if picker.input.pop().is_some() {
        return;
    }
    let parent = match picker.step {
        Root => return state.close_overlay(),
        Font | Theme => Root,
        Typography(_) => Font,
        Family(t) | Size(t) => Typography(t),
        Palette(_) => Theme,
    };
    browse(state, parent);
}

pub(super) fn confirm(state: &mut AppState) {
    use Browse::*;
    let Some(picker) = &state.theme_picker else {
        return;
    };
    let Some(choice) = picker.names.get(picker.selected) else {
        return;
    };
    let value = if picker.input.is_empty() {
        choice
    } else {
        &picker.input
    };
    let args = match picker.step {
        Root => choice.clone(),
        Font => format!("font {choice}"),
        Theme => format!("theme {choice}"),
        Typography(t) => format!("font {} {choice}", label(t)),
        Family(t) => format!("font {} family {value}", label(t)),
        Size(t) => format!("font {} size {value}", label(t)),
        Palette(Surface::Tui) => {
            let action = if picker.selected + 1 == picker.names.len() {
                Ok(ConfigAction::Edit(Edit::ResetTheme {
                    target: Surface::Tui,
                }))
            } else {
                shared_ui_logic::prefs::ThemeName::try_from(choice.clone())
                    .map(|value| ConfigAction::Edit(Edit::TuiTheme { value }))
                    .map_err(ConfigError::TuiTheme)
            };
            return execute_parsed(state, action);
        }
        Palette(t) => format!("theme {} {choice}", label(t)),
    };
    if let Some(parsed) = parse_config(&format!("/config {args}"), Surface::Tui) {
        execute_parsed(state, parsed);
    }
}
