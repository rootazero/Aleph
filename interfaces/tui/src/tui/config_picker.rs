//! Local navigation only. Edits always re-enter the scoped command queue.
use super::{
    app::{Action, AppState},
    slash::LocalCommand,
    theme,
};
use shared_ui_logic::prefs::config::Surface;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Browse {
    Root,
    Font,
    Theme,
    Typography(Surface),
    Family(Surface),
    Size(Surface),
    Palette(Surface),
}

pub(super) fn open(state: &mut AppState, step: Browse) {
    use Browse::*;
    let options = |values: &[&str]| values.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
    let mut diagnostics = Vec::new();
    let names = match step {
        Root => options(&["font", "theme"]),
        Font | Theme => options(&["desktop", "tui"]),
        Typography(_) => options(&["family", "size", "reset"]),
        Family(_) => options(&["system"]),
        Size(_) => std::iter::once("system".to_owned())
            .chain((6..=72).map(|n| n.to_string()))
            .collect(),
        Palette(Surface::Desktop) => options(&["system", "light", "dark", "reset"]),
        Palette(Surface::Tui) => {
            let (mut names, skipped) = theme::available_themes();
            diagnostics = skipped;
            names.push("reset".to_owned());
            names
        }
    };
    state.open_theme_picker(names, diagnostics);
    if let Some(picker) = state.theme_picker.as_mut() {
        picker.step = Some(step);
        if step != Palette(Surface::Tui) {
            picker.selected = 0;
        }
    }
}

pub(super) fn type_value(state: &mut AppState, text: &str) {
    let Some(picker) = state.theme_picker.as_mut() else {
        return;
    };
    if matches!(picker.step, Some(Browse::Family(_) | Browse::Size(_)))
        && !text.contains(['\r', '\n', '\u{85}', '\u{2028}', '\u{2029}'])
    {
        picker.input.push_str(text);
    }
}

pub(super) fn back(state: &mut AppState) {
    use Browse::*;
    let Some(picker) = state.theme_picker.as_mut() else {
        return;
    };
    if picker.input.pop().is_some() {
        return;
    }
    let parent = match picker.step {
        None | Some(Root) => return state.close_overlay(),
        Some(Font | Theme) => Root,
        Some(Typography(_)) => Font,
        Some(Family(t) | Size(t)) => Typography(t),
        Some(Palette(_)) => Theme,
    };
    open(state, parent);
}

pub(super) fn confirm(state: &mut AppState) -> Action {
    use Browse::*;
    let Some(picker) = &state.theme_picker else {
        return Action::None;
    };
    let Some(step) = picker.step else {
        super::commands::confirm_theme_pick(state);
        return Action::None;
    };
    let Some(choice) = picker.names.get(picker.selected) else {
        return Action::None;
    };
    let value = if picker.input.is_empty() {
        choice
    } else {
        &picker.input
    };
    let target = if choice == "desktop" {
        Surface::Desktop
    } else {
        Surface::Tui
    };
    let label = |t| {
        if t == Surface::Desktop {
            "desktop"
        } else {
            "tui"
        }
    };
    let next = match step {
        Root => {
            if choice == "font" {
                Font
            } else {
                Theme
            }
        }
        Font => Typography(target),
        Theme => Palette(target),
        Typography(t) if choice == "family" => Family(t),
        Typography(t) if choice == "size" => Size(t),
        _ => {
            let args = match step {
                Typography(t) => format!("font {} reset", label(t)),
                Family(t) => format!("font {} family {value}", label(t)),
                Size(t) => format!("font {} size {value}", label(t)),
                Palette(t) => format!("theme {} {choice}", label(t)),
                _ => unreachable!(),
            };
            state.close_overlay();
            return Action::LocalCommand(LocalCommand::Config(format!("/config {args}")));
        }
    };
    open(state, next);
    Action::None
}
