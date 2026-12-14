//! Shared single-line appearance commands. Hosts decide which targets are local.

use super::appearance::{DarkAltitude, FontScale, LightAltitude, Scheme};
use super::PanelPrefs;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Surface {
    Desktop,
    Tui,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Category {
    Font,
    Theme,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "value",
    rename_all = "camelCase",
    deny_unknown_fields
)]
pub enum TextSize {
    #[default]
    System,
    Scale(FontScale),
    Points(u8),
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Typography {
    pub family: Option<String>,
    pub size: TextSize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "value",
    rename_all = "camelCase",
    deny_unknown_fields
)]
pub enum Edit {
    Family(Option<String>),
    Size(TextSize),
    ResetFont,
    DesktopTheme {
        scheme: Scheme,
        light: Option<LightAltitude>,
        dark: Option<DarkAltitude>,
    },
    TuiTheme(String),
    ResetTheme,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum ConfigCommand {
    List,
    Query { target: Surface, category: Category },
    Edit { target: Surface, edit: Edit },
    ReopenTui,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct ConfigError(&'static str);

const SIZE_ERROR: ConfigError =
    ConfigError("Expected system, 6–72 whole points, or a Desktop scale preset");
const PALETTE_ERROR: ConfigError =
    ConfigError("Choose a palette matching the light or dark scheme");

/// One family only. Exclude quoting, option prefixes and host separators.
pub fn validate_family(name: &str) -> Result<(), ConfigError> {
    if name.trim() != name
        || name.starts_with('-')
        || name.chars().count() > 128
        || !name.chars().any(char::is_alphanumeric)
        || !name
            .chars()
            .all(|c| c.is_alphanumeric() || " ._+-()".contains(c))
    {
        return Err(ConfigError(
            "Expected one font family of at most 128 characters without host delimiters",
        ));
    }
    Ok(())
}

pub fn validate_points(points: u8) -> Result<(), ConfigError> {
    (6..=72).contains(&points).then_some(()).ok_or(SIZE_ERROR)
}

/// The native theme loader additionally checks availability and file contents.
pub fn validate_theme_name(name: &str) -> Result<(), ConfigError> {
    if matches!(name, "list" | "reload")
        || name.len() > 64
        || !name.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
        || !name
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
    {
        return Err(ConfigError(
            "Expected a non-reserved TUI theme name matching [a-z][a-z0-9-]{0,63}",
        ));
    }
    Ok(())
}

impl TextSize {
    pub fn validate(self, target: Surface) -> Result<(), ConfigError> {
        match self {
            Self::Scale(_) if target == Surface::Tui => Err(SIZE_ERROR),
            Self::Points(points) => validate_points(points),
            _ => Ok(()),
        }
    }
}

impl Edit {
    /// Recheck typed host requests too, before committing any part of an edit.
    pub fn validate(&self, target: Surface) -> Result<(), ConfigError> {
        match self {
            Self::Family(Some(name)) => validate_family(name),
            Self::Family(None) | Self::ResetFont | Self::ResetTheme => Ok(()),
            Self::Size(size) => size.validate(target),
            Self::TuiTheme(name) if target == Surface::Tui => validate_theme_name(name),
            Self::DesktopTheme {
                scheme,
                light,
                dark,
            } if target == Surface::Desktop => {
                if light.is_some() && *scheme != Scheme::Light
                    || dark.is_some() && *scheme != Scheme::Dark
                {
                    return Err(PALETTE_ERROR);
                }
                Ok(())
            }
            _ => Err(ConfigError("Theme does not match the selected target")),
        }
    }
}

fn word(input: &str) -> (&str, &str) {
    let (head, tail) = input.split_once(char::is_whitespace).unwrap_or((input, ""));
    (head, tail.trim_start())
}

fn parse_family(input: &str) -> Edit {
    let name = input
        .strip_prefix('"')
        .and_then(|v| v.strip_suffix('"'))
        .or_else(|| input.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')))
        .unwrap_or(input);
    Edit::Family((name != "system").then(|| name.to_owned()))
}

fn parse_points(input: &str) -> Option<TextSize> {
    if input == "system" {
        Some(TextSize::System)
    } else if input.bytes().all(|c| c.is_ascii_digit()) {
        input.parse().ok().map(TextSize::Points)
    } else {
        None
    }
}

/// Translate settings axes through the same edits as slash commands.
pub(super) fn font_edit(axis: &str, value: &str) -> Result<Edit, ConfigError> {
    let edit = match axis {
        "fontFamily" => Edit::Family((value != "system").then(|| value.to_owned())),
        "fontScale" => Edit::Size(TextSize::Scale(super::parse_axis(value).ok_or(SIZE_ERROR)?)),
        "fontSize" => Edit::Size(parse_points(value).ok_or(SIZE_ERROR)?),
        _ => return Err(ConfigError("Unknown font setting")),
    };
    Ok(edit)
}

fn parse_theme(target: Surface, input: &str) -> Result<Edit, ConfigError> {
    if input == "reset" {
        return Ok(Edit::ResetTheme);
    }
    if target == Surface::Tui {
        return Ok(Edit::TuiTheme(input.to_owned()));
    }
    let (mode, palette) = word(input);
    let scheme =
        super::parse_axis(mode).ok_or(ConfigError("Expected system, light, dark or reset"))?;
    let (light, dark) = match (scheme, palette) {
        (_, "") => (None, None),
        (Scheme::Light, name) => (Some(super::parse_axis(name).ok_or(PALETTE_ERROR)?), None),
        (Scheme::Dark, name) => (None, Some(super::parse_axis(name).ok_or(PALETTE_ERROR)?)),
        (Scheme::System, _) => return Err(PALETTE_ERROR),
    };
    Ok(Edit::DesktopTheme {
        scheme,
        light,
        dark,
    })
}

/// `None` is ordinary chat. Every error after a complete command word stays local.
pub fn parse_config(input: &str) -> Option<Result<ConfigCommand, ConfigError>> {
    let args = input.trim_start().strip_prefix("/config")?;
    if (!args.is_empty() && !args.starts_with(char::is_whitespace))
        || input.contains(['\r', '\n', '\u{85}', '\u{2028}', '\u{2029}'])
    {
        return None;
    }
    if input.chars().any(char::is_control) {
        return Some(Err(ConfigError(
            "Control characters are not allowed in /config",
        )));
    }
    Some(parse_args(args.trim()))
}

fn parse_args(args: &str) -> Result<ConfigCommand, ConfigError> {
    let (category, rest) = word(args);
    let category = match category {
        "" => return Ok(ConfigCommand::List),
        "font" | "fond" => Category::Font,
        "theme" => Category::Theme,
        _ => return Err(ConfigError("Expected /config font or /config theme")),
    };
    let (target, action) = word(rest);
    let target = match target {
        "desktop" | "panel" => Surface::Desktop,
        "tui" => Surface::Tui,
        _ => return Err(ConfigError("Expected desktop or tui")),
    };
    if action.is_empty() {
        return Ok(ConfigCommand::Query { target, category });
    }
    let edit = match category {
        Category::Theme => parse_theme(target, action)?,
        Category::Font => match word(action) {
            ("family", name) => parse_family(name),
            ("size", size) => Edit::Size(
                parse_points(size)
                    .or_else(|| super::parse_axis(size).map(TextSize::Scale))
                    .ok_or(SIZE_ERROR)?,
            ),
            ("reset", "") => Edit::ResetFont,
            ("reopen", "") if target == Surface::Tui => return Ok(ConfigCommand::ReopenTui),
            _ => return Err(ConfigError("Expected family, size, reset or TUI reopen")),
        },
    };
    edit.validate(target)?;
    Ok(ConfigCommand::Edit { target, edit })
}

/// Returns whether a valid edit changed any preference.
pub fn apply_desktop(prefs: &mut PanelPrefs, edit: &Edit) -> Result<bool, ConfigError> {
    edit.validate(Surface::Desktop)?;
    let appearance = &mut prefs.appearance;
    let before = appearance.clone();
    match edit {
        Edit::Family(name) => appearance.font_family.clone_from(name),
        Edit::Size(size) => appearance.set_text_size(*size),
        Edit::ResetFont => {
            appearance.font_family = None;
            appearance.set_text_size(TextSize::System);
        }
        Edit::DesktopTheme {
            scheme,
            light,
            dark,
        } => {
            appearance.scheme = *scheme;
            if let Some(light) = light {
                appearance.light = *light;
            }
            if let Some(dark) = dark {
                appearance.dark = *dark;
            }
        }
        Edit::ResetTheme => {
            appearance.scheme = Scheme::default();
            appearance.light = LightAltitude::default();
            appearance.dark = DarkAltitude::default();
        }
        Edit::TuiTheme(_) => unreachable!("validated Desktop edit"),
    }
    Ok(*appearance != before)
}

#[cfg(test)]
mod config_contract {
    use super::*;
    use crate::prefs::{appearance::PixelCompanion, reset_appearance, restore, set_appearance};
    use serde_json::json;

    fn command(input: &str) -> ConfigCommand {
        parse_config(input).unwrap().unwrap()
    }

    #[test]
    fn only_single_line_commands_are_local() {
        for input in [
            "",
            "/configuration",
            "explain /config",
            "`/config`",
            "/config\n",
            "\r/config",
            "/config theme tui\njade",
            "/config\u{2028}font tui reset",
        ] {
            assert_eq!(parse_config(input), None, "{input:?}");
        }
        assert_eq!(command(" /config  "), ConfigCommand::List);
        assert_eq!(
            command("/config font tui"),
            ConfigCommand::Query {
                target: Surface::Tui,
                category: Category::Font
            }
        );
        assert_eq!(
            command("/config theme panel"),
            ConfigCommand::Query {
                target: Surface::Desktop,
                category: Category::Theme
            }
        );
        assert_eq!(command("/config font tui reopen"), ConfigCommand::ReopenTui);
    }

    #[test]
    fn aliases_quotes_and_boundaries() {
        assert_eq!(
            command("/config fond panel size 6"),
            command("/config font desktop size 6")
        );
        assert_eq!(
            command("/config font tui size 72"),
            ConfigCommand::Edit {
                target: Surface::Tui,
                edit: Edit::Size(TextSize::Points(72))
            }
        );
        for name in ["Noto Sans 思源", "\"Noto Sans 思源\"", "'Noto Sans 思源'"] {
            assert_eq!(
                command(&format!("/config font tui family {name}")),
                ConfigCommand::Edit {
                    target: Surface::Tui,
                    edit: Edit::Family(Some("Noto Sans 思源".into()))
                }
            );
        }
        for (input, expected) in [
            (
                "font tui family system",
                json!({"kind":"family","value":null}),
            ),
            (
                "font desktop size system",
                json!({"kind":"size","value":{"kind":"system"}}),
            ),
            (
                "font desktop size cozy",
                json!({"kind":"size","value":{"kind":"scale","value":"cozy"}}),
            ),
            ("theme tui jade", json!({"kind":"tuiTheme","value":"jade"})),
            ("font tui reset", json!({"kind":"resetFont"})),
            ("theme desktop reset", json!({"kind":"resetTheme"})),
        ] {
            let ConfigCommand::Edit { edit, .. } = command(&format!("/config {input}")) else {
                panic!("{input}")
            };
            assert_eq!(serde_json::to_value(&edit).unwrap(), expected);
            assert_eq!(serde_json::from_value::<Edit>(expected).unwrap(), edit);
        }
    }

    #[test]
    fn malformed_commands_are_local_errors() {
        for args in [
            "unknown",
            "font",
            "font mobile",
            "font desktop reopen",
            "font tui reset now",
            "font tui size 73",
            "font tui size 5",
            "font tui size 7.5",
            "font tui size +7",
            "font tui size 12 pt",
            "font tui size large",
            "font desktop size unknown",
            "font tui family",
            "font tui family \"\"",
            "font tui family 'Mono",
            "font tui family \"Mono\" extra",
            "font tui family a\u{1b}b",
            "font tui family a\tb",
            "font tui family Mono:size=20",
            "font tui family A,B",
            "font tui family A;B",
            "font tui family A\\B",
            "theme desktop system sunrise",
            "theme desktop dark sunrise",
            "theme desktop light andromeda",
            "theme tui ../jade",
            "theme tui jade extra",
            "theme tui list",
        ] {
            assert!(
                parse_config(&format!("/config {args}")).unwrap().is_err(),
                "{args:?}"
            );
        }
        assert!(
            parse_config(&format!("/config font tui family {}", "Z".repeat(129)))
                .unwrap()
                .is_err()
        );
    }

    #[test]
    fn typed_edits_validate_before_mutating() {
        let mut prefs = PanelPrefs::default();
        for invalid in [
            Edit::Family(Some("Mono:weight=bold".into())),
            Edit::Size(TextSize::Points(73)),
            Edit::TuiTheme("jade".into()),
            Edit::DesktopTheme {
                scheme: Scheme::Dark,
                light: Some(LightAltitude::Sunrise),
                dark: None,
            },
        ] {
            assert!(apply_desktop(&mut prefs, &invalid).is_err());
            assert_eq!(prefs, PanelPrefs::default());
        }
        assert!(Edit::Size(TextSize::Scale(FontScale::Large))
            .validate(Surface::Tui)
            .is_err());
    }

    #[test]
    fn changes_preserve_other_fields_and_reset_only_their_category() {
        let mut prefs = PanelPrefs::default();
        prefs.workspace_width = Some(420);
        prefs.appearance.pixel_companion = PixelCompanion::Off;
        let mut change = |args: &str| {
            let ConfigCommand::Edit { edit, .. } = command(&format!("/config {args}")) else {
                panic!()
            };
            assert!(apply_desktop(&mut prefs, &edit).unwrap());
            assert!(!apply_desktop(&mut prefs, &edit).unwrap());
            prefs.appearance.clone()
        };
        change("theme desktop light sunrise");
        change("theme desktop dark lowOrbit");
        let theme = change("theme desktop system");
        assert_eq!(
            (theme.scheme, theme.light, theme.dark),
            (
                Scheme::System,
                LightAltitude::Sunrise,
                DarkAltitude::LowOrbit
            )
        );
        change("font desktop family Noto Sans");
        change("font desktop size 13");
        assert_eq!(change("font desktop reset"), theme);
        change("font desktop family Noto Sans");
        change("font desktop size 14");
        let reset = change("theme desktop reset");
        assert_eq!(
            (reset.scheme, reset.light, reset.dark),
            (
                Scheme::System,
                LightAltitude::CloudLine,
                DarkAltitude::Andromeda
            )
        );
        assert_eq!(reset.font_family.as_deref(), Some("Noto Sans"));
        assert_eq!(reset.font_size, Some(14));
        reset_appearance(&mut prefs);
        assert_eq!(prefs.appearance.font_family, None);
        assert_eq!(prefs.appearance.text_size(), TextSize::System);
        assert_eq!(prefs.appearance.pixel_companion, PixelCompanion::Off);
        assert_eq!(prefs.workspace_width, Some(420));
    }

    #[test]
    fn stored_points_supersede_a_stale_scale_but_legacy_default_inherits() {
        let explicit = restore(Some(
            r#"{"version":1,"appearance":{"fontSize":16,"fontScale":"cozy"}}"#,
        ))
        .prefs
        .appearance;
        assert_eq!(explicit.text_size(), TextSize::Points(16));
        assert_eq!(explicit.font_scale, FontScale::Default);
        let legacy = restore(Some(
            r#"{"version":1,"appearance":{"fontScale":"default"}}"#,
        ))
        .prefs
        .appearance;
        assert_eq!(legacy.text_size(), TextSize::System);
    }

    #[test]
    fn settings_and_restore_share_exclusive_size_and_family_validation() {
        let mut prefs = restore(Some(
            r#"{"version":1,"appearance":{"fontFamily":"A,B","fontSize":73,"fontScale":"large"}}"#,
        ))
        .prefs;
        assert_eq!(prefs.appearance.font_family, None);
        assert_eq!(
            prefs.appearance.text_size(),
            TextSize::Scale(FontScale::Large)
        );
        assert!(!set_appearance(&mut prefs, "fontSize", "5"));
        assert!(!set_appearance(&mut prefs, "fontSize", "cozy"));
        assert!(!set_appearance(&mut prefs, "fontScale", "14"));
        assert!(!set_appearance(&mut prefs, "fontFamily", "Mono; test"));
        assert!(set_appearance(&mut prefs, "fontFamily", "思源 黑体"));
        for (axis, value, expected) in [
            ("fontSize", "14", TextSize::Points(14)),
            ("fontScale", "default", TextSize::Scale(FontScale::Default)),
            ("fontSize", "system", TextSize::System),
            ("fontScale", "cozy", TextSize::Scale(FontScale::Cozy)),
        ] {
            assert!(set_appearance(&mut prefs, axis, value));
            let restored = restore(Some(&prefs.to_json())).prefs;
            assert_eq!(restored.appearance.text_size(), expected);
            assert_eq!(
                restored.appearance.font_family.as_deref(),
                Some("思源 黑体")
            );
            assert_eq!(restored, prefs);
        }
        assert!(set_appearance(&mut prefs, "fontFamily", "system"));
        assert_eq!(prefs.appearance.font_family, None);
        assert_eq!(prefs.appearance.font_scale, FontScale::Cozy);
    }
}
