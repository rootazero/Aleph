//! Closed, local appearance operations shared by the Panel and TUI.

use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::{
    appearance::{DarkAltitude, FontFamily, FontScale, FontSize, LightAltitude, Scheme},
    set_appearance, tui_theme, PanelPrefs,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct ThemeName(String);

impl TryFrom<String> for ThemeName {
    type Error = String;

    fn try_from(name: String) -> Result<Self, Self::Error> {
        tui_theme::validate_name(&name)?;
        Ok(Self(name))
    }
}

impl Default for ThemeName {
    fn default() -> Self {
        Self(tui_theme::Preset::default().name().to_owned())
    }
}

impl ThemeName {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DesktopPrefs {
    pub family: Option<FontFamily>,
    pub size: Option<FontScale>,
    pub scheme: Scheme,
    pub light: LightAltitude,
    pub dark: DarkAltitude,
}

impl From<&PanelPrefs> for DesktopPrefs {
    fn from(panel: &PanelPrefs) -> Self {
        let a = &panel.appearance;
        Self {
            family: a.font_family.clone(),
            // The legacy Panel sends no scale override for its default preset.
            size: (a.font_scale != FontScale::Default).then_some(a.font_scale),
            scheme: a.scheme,
            light: a.light,
            dark: a.dark,
        }
    }
}

impl DesktopPrefs {
    /// Preserve the Panel's own unrelated axes and shortcuts.
    pub fn write_to_panel(&self, panel: &mut PanelPrefs) {
        let a = &mut panel.appearance;
        a.font_family.clone_from(&self.family);
        a.font_scale = self.size.unwrap_or_default();
        a.scheme = self.scheme;
        a.light = self.light;
        a.dark = self.dark;
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TuiPrefs {
    pub family: Option<FontFamily>,
    pub size: Option<FontSize>,
    pub theme: ThemeName,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppearancePrefs {
    pub desktop: DesktopPrefs,
    pub tui: TuiPrefs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Surface {
    Desktop,
    Tui,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "step",
    content = "target",
    rename_all = "camelCase",
    deny_unknown_fields
)]
pub enum Browse {
    Root,
    Font,
    Theme,
    Typography(Surface),
    Family(Surface),
    Size(Surface),
    Palette(Surface),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "action",
    content = "value",
    rename_all = "camelCase",
    deny_unknown_fields
)]
pub enum ConfigAction {
    Browse(Browse),
    Edit(Edit),
    ReloadTui,
}

// Null explicitly clears an override. Missing values are malformed requests.
fn required_value<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    Option::<T>::deserialize(deserializer)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase", deny_unknown_fields)]
pub enum Edit {
    Family {
        target: Surface,
        #[serde(deserialize_with = "required_value")]
        value: Option<FontFamily>,
    },
    DesktopSize {
        #[serde(deserialize_with = "required_value")]
        value: Option<FontScale>,
    },
    TuiSize {
        #[serde(deserialize_with = "required_value")]
        value: Option<FontSize>,
    },
    ResetFont {
        target: Surface,
    },
    Scheme {
        value: Scheme,
    },
    Light {
        value: LightAltitude,
    },
    Dark {
        value: DarkAltitude,
    },
    TuiTheme {
        value: ThemeName,
    },
    ResetTheme {
        target: Surface,
    },
}

impl Edit {
    #[must_use]
    pub fn target(&self) -> Surface {
        match self {
            Self::Family { target, .. }
            | Self::ResetFont { target }
            | Self::ResetTheme { target } => *target,
            Self::TuiSize { .. } | Self::TuiTheme { .. } => Surface::Tui,
            Self::DesktopSize { .. }
            | Self::Scheme { .. }
            | Self::Light { .. }
            | Self::Dark { .. } => Surface::Desktop,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ConfigError {
    #[error("expected font or theme")]
    Category,
    #[error("expected desktop or tui")]
    Target,
    #[error("expected family, size or reset")]
    Font,
    #[error("expected a single nonempty font family of up to 128 characters")]
    Family,
    #[error("expected system or an integer size from 8 to 48")]
    Size,
    #[error("expected system, light, dark, reset or a matching Desktop palette")]
    DesktopTheme,
    #[error("{0}")]
    TuiTheme(String),
}

/// Only exact local command words consume input, including invalid arguments.
#[must_use]
pub fn parse_config(text: &str, local: Surface) -> Option<Result<ConfigAction, ConfigError>> {
    let (word, args) = split_word(text.trim_start());
    if word.eq_ignore_ascii_case("/config") {
        Some(config(args))
    } else if word.eq_ignore_ascii_case("/theme") {
        Some(match local {
            Surface::Tui if args.eq_ignore_ascii_case("reload") => Ok(ConfigAction::ReloadTui),
            Surface::Tui if args.eq_ignore_ascii_case("list") => {
                Ok(ConfigAction::Browse(Browse::Palette(local)))
            }
            Surface::Tui if !args.is_empty() => ThemeName::try_from(args.to_owned())
                .map(|value| ConfigAction::Edit(Edit::TuiTheme { value }))
                .map_err(ConfigError::TuiTheme),
            _ => theme(local, args),
        })
    } else {
        None
    }
}

fn split_word(input: &str) -> (&str, &str) {
    input
        .split_once(char::is_whitespace)
        .map_or((input, ""), |(word, rest)| (word, rest.trim_matches(' ')))
}

fn config(args: &str) -> Result<ConfigAction, ConfigError> {
    let (category, args) = split_word(args);
    let font = match category.to_ascii_lowercase().as_str() {
        "" => return Ok(ConfigAction::Browse(Browse::Root)),
        "font" | "fond" => true,
        "theme" => false,
        _ => return Err(ConfigError::Category),
    };
    let (target, rest) = split_word(args);
    let target = match target.to_ascii_lowercase().as_str() {
        "" => {
            return Ok(ConfigAction::Browse(if font {
                Browse::Font
            } else {
                Browse::Theme
            }))
        }
        "desktop" => Surface::Desktop,
        "tui" => Surface::Tui,
        _ => return Err(ConfigError::Target),
    };
    if font {
        typography(target, rest)
    } else {
        theme(target, rest)
    }
}

fn typography(target: Surface, args: &str) -> Result<ConfigAction, ConfigError> {
    let (axis, raw) = split_word(args);
    let system = raw.eq_ignore_ascii_case("system");
    let edit = match axis.to_ascii_lowercase().as_str() {
        "" => return Ok(ConfigAction::Browse(Browse::Typography(target))),
        "reset" if raw.is_empty() => Edit::ResetFont { target },
        "family" if raw.is_empty() => return Ok(ConfigAction::Browse(Browse::Family(target))),
        "size" if raw.is_empty() => return Ok(ConfigAction::Browse(Browse::Size(target))),
        "family" => {
            let value = if system {
                None
            } else {
                let name = if let Some(rest) = raw.strip_prefix('"') {
                    rest.strip_suffix('"').ok_or(ConfigError::Family)?
                } else {
                    raw
                };
                Some(FontFamily::try_from(name.to_owned()).map_err(|_| ConfigError::Family)?)
            };
            Edit::Family { target, value }
        }
        "size" => {
            let size = if system {
                None
            } else {
                if !raw.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(ConfigError::Size);
                }
                let px = raw.parse::<u8>().map_err(|_| ConfigError::Size)?;
                Some(FontSize::try_from(px).map_err(|_| ConfigError::Size)?)
            };
            match target {
                Surface::Desktop => Edit::DesktopSize {
                    value: size.map(FontScale::Custom),
                },
                Surface::Tui => Edit::TuiSize { value: size },
            }
        }
        _ => return Err(ConfigError::Font),
    };
    Ok(ConfigAction::Edit(edit))
}

fn theme(target: Surface, args: &str) -> Result<ConfigAction, ConfigError> {
    if args.is_empty() {
        return Ok(ConfigAction::Browse(Browse::Palette(target)));
    }
    let edit = if args.eq_ignore_ascii_case("reset") {
        Edit::ResetTheme { target }
    } else if target == Surface::Tui {
        Edit::TuiTheme {
            value: ThemeName::try_from(args.to_owned()).map_err(ConfigError::TuiTheme)?,
        }
    } else {
        let (mode, palette) = split_word(args);
        let mode = mode.to_ascii_lowercase();
        let mut panel = PanelPrefs::default();
        let (axis, value) = if palette.is_empty() {
            ("scheme", mode.as_str())
        } else {
            (mode.as_str(), palette)
        };
        if !matches!(axis, "scheme" | "light" | "dark") || !set_appearance(&mut panel, axis, value)
        {
            return Err(ConfigError::DesktopTheme);
        }
        match axis {
            "light" => Edit::Light {
                value: panel.appearance.light,
            },
            "dark" => Edit::Dark {
                value: panel.appearance.dark,
            },
            _ => Edit::Scheme {
                value: panel.appearance.scheme,
            },
        }
    };
    Ok(ConfigAction::Edit(edit))
}

/// Apply a validated edit. Community file I/O is the native caller's responsibility.
pub fn apply_edit(prefs: &mut AppearancePrefs, edit: Edit) -> Result<(), ConfigError> {
    let AppearancePrefs { desktop, tui } = prefs;
    match edit {
        Edit::Family { target, value } => match target {
            Surface::Desktop => desktop.family = value,
            Surface::Tui => tui.family = value,
        },
        Edit::DesktopSize { value } => desktop.size = value,
        Edit::TuiSize { value } => tui.size = value,
        Edit::ResetFont {
            target: Surface::Desktop,
        } => {
            desktop.family = None;
            desktop.size = None;
        }
        Edit::ResetFont {
            target: Surface::Tui,
        } => {
            tui.family = None;
            tui.size = None;
        }
        Edit::Scheme { value } => desktop.scheme = value,
        Edit::Light { value } => {
            desktop.scheme = Scheme::Light;
            desktop.light = value;
        }
        Edit::Dark { value } => {
            desktop.scheme = Scheme::Dark;
            desktop.dark = value;
        }
        Edit::TuiTheme { value } => tui.theme = value,
        Edit::ResetTheme {
            target: Surface::Desktop,
        } => {
            desktop.scheme = Scheme::default();
            desktop.light = LightAltitude::default();
            desktop.dark = DarkAltitude::default();
        }
        Edit::ResetTheme {
            target: Surface::Tui,
        } => tui.theme = ThemeName::default(),
    }
    Ok(())
}
