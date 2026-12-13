//! Personal Panel preferences: appearance and keyboard shortcuts.
//!
//! Preferences are per device and stored by the Panel host under
//! [`PREFS_STORAGE_KEY`]. Unlike `panel::layout`, they are not scoped to a
//! Gateway endpoint or subject. This module is not behind the `panel`
//! feature, because the Leptos Panel's default build reads the appearance
//! enums from here too.

pub mod appearance;
pub mod command;
pub mod commands;
pub mod tui_theme;
#[cfg(all(feature = "native-prefs", not(target_arch = "wasm32")))]
pub mod native;

pub use appearance::{DarkAltitude, FontFamily, FontScale, FontSize, LightAltitude, Scheme};
pub use command::{
    apply_edit, parse_config, AppearancePrefs, Browse, ConfigAction, ConfigError, DesktopPrefs,
    Edit, Surface, ThemeName, TuiPrefs,
};
pub use tui_theme::{parse_palette, PaletteData};

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use appearance::{Appearance, Density, Roundness, Translucency};

use crate::transcript::DiffViewMode;

/// Storage key for [`PanelPrefs`] JSON.
pub const PREFS_STORAGE_KEY: &str = "aleph.panel.prefs.v1";

/// The only preference format this build reads.
pub const PREFS_VERSION: u32 = 1;

const DEFAULT_TYPING_SPEED: u16 = 100;

/// A user's choice for one command's key.
///
/// Serialised as `{"key": "mod+k"}` or `"cleared"`. A command with no entry
/// uses its default key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Binding {
    Key(String),
    Cleared,
}

/// Everything the Panel stores about personal preferences.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PanelPrefs {
    pub version: u32,
    #[serde(deserialize_with = "restore_appearance")]
    pub appearance: Appearance,
    #[serde(deserialize_with = "restore_keybindings")]
    pub keybindings: BTreeMap<String, Binding>,
    #[serde(rename = "diffViewMode", deserialize_with = "restore_diff_mode")]
    pub diff_view_mode: DiffViewMode,
    #[serde(
        rename = "workspaceWidth",
        deserialize_with = "restore_workspace_width"
    )]
    pub workspace_width: Option<u32>,
    #[serde(rename = "rightWorkspaceSlot", deserialize_with = "lenient")]
    pub right_workspace_slot: Option<RightWorkspaceSlot>,
    #[serde(rename = "typingSpeed", deserialize_with = "restore_typing_speed")]
    pub typing_speed: u16,
}

/// The device-local selection in the shared right workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RightWorkspaceSlot {
    Subagents,
    Artifacts,
    Tray,
    Capabilities,
    Browser,
    Approvals,
}

/// Read one stored field, turning a value this build does not know (written
/// by a newer build, or damaged) into `None` instead of failing the whole
/// preference object. Every field restores this way, so one bad value never
/// costs the user their other preferences.
pub(crate) fn lenient<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).ok())
}

fn restore_appearance<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Appearance, D::Error> {
    Ok(lenient(deserializer)?.unwrap_or_default())
}

/// Keeps every binding this build can read and drops the others.
fn restore_keybindings<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeMap<String, Binding>, D::Error> {
    let entries: Option<BTreeMap<String, serde_json::Value>> = lenient(deserializer)?;
    Ok(entries
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(command, binding)| Some((command, serde_json::from_value(binding).ok()?)))
        .collect())
}

/// A stored width can survive a change in the available window size.
pub fn valid_workspace_width(width: u32) -> Option<u32> {
    (width >= 280).then_some(width)
}

fn restore_workspace_width<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<u32>, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(value
        .as_u64()
        .and_then(|number| u32::try_from(number).ok())
        .and_then(valid_workspace_width))
}

fn restore_typing_speed<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<u16, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value)
        .ok()
        .filter(|speed| valid_typing_speed(*speed))
        .unwrap_or(DEFAULT_TYPING_SPEED))
}

fn restore_diff_mode<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<DiffViewMode, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(value
        .as_str()
        .and_then(DiffViewMode::parse)
        .unwrap_or_default())
}

impl Default for PanelPrefs {
    fn default() -> Self {
        Self {
            version: PREFS_VERSION,
            appearance: Appearance::default(),
            keybindings: BTreeMap::new(),
            diff_view_mode: DiffViewMode::default(),
            workspace_width: None,
            right_workspace_slot: None,
            typing_speed: DEFAULT_TYPING_SPEED,
        }
    }
}

impl PanelPrefs {
    /// The JSON written back to storage.
    #[must_use]
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }
}

/// Why stored preferences were replaced by defaults.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrefsRepair {
    /// The stored text was not a readable preference object.
    Corrupt,
    /// The stored object carries a version this build does not read.
    UnknownVersion(u32),
}

/// Preferences read from storage, plus the repair applied, if any.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoredPrefs {
    pub prefs: PanelPrefs,
    pub repair: Option<PrefsRepair>,
}

/// Read stored preferences. Nothing stored gives defaults with no repair;
/// unreadable text or a missing/unknown version gives defaults with a repair
/// so the caller writes the defaults back. Unknown fields are ignored.
#[must_use]
pub fn restore(stored: Option<&str>) -> RestoredPrefs {
    let Some(text) = stored else {
        return RestoredPrefs {
            prefs: PanelPrefs::default(),
            repair: None,
        };
    };
    let reset = |repair| RestoredPrefs {
        prefs: PanelPrefs::default(),
        repair: Some(repair),
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(text) else {
        return reset(PrefsRepair::Corrupt);
    };
    let version = value.get("version").and_then(serde_json::Value::as_u64);
    match version {
        None => return reset(PrefsRepair::Corrupt),
        Some(version) if version != u64::from(PREFS_VERSION) => {
            let version = u32::try_from(version).unwrap_or(u32::MAX);
            return reset(PrefsRepair::UnknownVersion(version));
        }
        Some(_) => {}
    }
    match serde_json::from_value::<PanelPrefs>(value) {
        Ok(prefs) => RestoredPrefs {
            prefs,
            repair: None,
        },
        Err(_) => reset(PrefsRepair::Corrupt),
    }
}

/// Restore the appearance axes while keeping the companion’s visibility.
pub fn reset_appearance(prefs: &mut PanelPrefs) {
    prefs.appearance = Appearance {
        pixel_companion: prefs.appearance.pixel_companion,
        ..Appearance::default()
    };
}

/// Set one appearance axis from its serialised name and value, e.g.
/// `("dark", "pleiades")`. Returns false and changes nothing when the axis or
/// value is unknown.
pub fn set_appearance(prefs: &mut PanelPrefs, axis: &str, value: &str) -> bool {
    fn parse<T: serde::de::DeserializeOwned>(value: &str) -> Option<T> {
        serde_json::from_value(serde_json::Value::from(value)).ok()
    }
    let appearance = &mut prefs.appearance;
    let applied = match axis {
        "scheme" => parse::<Scheme>(value).map(|v| appearance.scheme = v),
        "light" => parse::<LightAltitude>(value).map(|v| appearance.light = v),
        "dark" => parse::<DarkAltitude>(value).map(|v| appearance.dark = v),
        "translucency" => parse::<Translucency>(value).map(|v| appearance.translucency = v),
        "fontScale" => parse::<FontScale>(value).map(|v| appearance.font_scale = v),
        "roundness" => parse::<Roundness>(value).map(|v| appearance.roundness = v),
        "density" => parse::<Density>(value).map(|v| appearance.density = v),
        "pixelCompanion" => {
            parse::<appearance::PixelCompanion>(value).map(|v| appearance.pixel_companion = v)
        }
        _ => None,
    };
    applied.is_some()
}

fn valid_typing_speed(speed: u16) -> bool {
    (50..=400).contains(&speed) && speed.is_multiple_of(10)
}

pub fn set_typing_speed(prefs: &mut PanelPrefs, speed: u16) -> bool {
    if !valid_typing_speed(speed) {
        return false;
    }
    prefs.typing_speed = speed;
    true
}

/// Set or remove a user binding. `None` restores the command's default.
pub fn set_binding(prefs: &mut PanelPrefs, command: &str, binding: Option<Binding>) {
    match binding {
        Some(binding) => {
            prefs.keybindings.insert(command.to_owned(), binding);
        }
        None => {
            prefs.keybindings.remove(command);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_width_restores_valid_legacy_fields_without_losing_neighbors() {
        for (field, expected) in [
            ("", None),
            (r#", "workspaceWidth": 384"#, Some(384)),
            (r#", "workspaceWidth": 100"#, None),
            (r#", "workspaceWidth": -1"#, None),
            (r#", "workspaceWidth": "wide""#, None),
        ] {
            let stored = format!(
                r#"{{"version":1,"appearance":{{"scheme":"dark"}},"keybindings":{{"chat.new":"cleared"}}{field}}}"#
            );
            let restored = restore(Some(&stored));
            assert_eq!(restored.repair, None);
            assert_eq!(restored.prefs.workspace_width, expected);
            let encoded: serde_json::Value =
                serde_json::from_str(&restored.prefs.to_json()).unwrap();
            assert_eq!(encoded["appearance"]["scheme"], "dark");
            assert_eq!(encoded["keybindings"]["chat.new"], "cleared");
        }
    }

    #[test]
    fn workspace_width_roundtrip_and_reset_preserves_other_preferences() {
        let mut prefs = PanelPrefs::default();
        prefs.appearance.scheme = Scheme::Dark;
        prefs.workspace_width = Some(420);
        let restored = restore(Some(&prefs.to_json())).prefs;
        assert_eq!(restored.workspace_width, Some(420));
        let mut reset = restored;
        reset.workspace_width = None;
        assert_eq!(
            restore(Some(&reset.to_json())).prefs.appearance.scheme,
            Scheme::Dark
        );
        assert_eq!(restore(Some(&reset.to_json())).prefs.workspace_width, None);
    }

    #[test]
    fn workspace_slot_restore_preserves_existing_preferences() {
        for (field, expected) in [
            ("", None),
            (
                r#", "rightWorkspaceSlot":"browser""#,
                Some(RightWorkspaceSlot::Browser),
            ),
            (r#", "rightWorkspaceSlot":"future""#, None),
            (r#", "rightWorkspaceSlot":false"#, None),
        ] {
            let stored = format!(r#"{{"version":1,"workspaceWidth":384{field}}}"#);
            let restored = restore(Some(&stored));
            assert_eq!(restored.repair, None);
            assert_eq!(restored.prefs.right_workspace_slot, expected);
            assert_eq!(restored.prefs.workspace_width, Some(384));
            assert_eq!(
                restore(Some(&restored.prefs.to_json())).prefs,
                restored.prefs
            );
        }
    }

    #[test]
    fn diff_mode_restore_preserves_existing_preferences() {
        for (field, expected) in [
            ("", "auto"),
            (r#", "diffViewMode":"split""#, "split"),
            (r#", "diffViewMode":"future""#, "auto"),
            (r#", "diffViewMode":false"#, "auto"),
        ] {
            let stored = format!(
                r#"{{"version":1,"appearance":{{"scheme":"dark"}},"keybindings":{{"chat.new":"cleared"}}{field}}}"#
            );
            let restored = restore(Some(&stored));
            assert_eq!(restored.repair, None);
            let encoded: serde_json::Value =
                serde_json::from_str(&restored.prefs.to_json()).unwrap();
            assert_eq!(encoded["appearance"]["scheme"], "dark");
            assert_eq!(encoded["keybindings"]["chat.new"], "cleared");
            assert_eq!(encoded["diffViewMode"], expected);
        }
    }

    #[test]
    fn restore_none_is_default_without_repair() {
        let restored = restore(None);
        assert_eq!(restored.prefs, PanelPrefs::default());
        assert_eq!(restored.repair, None);
    }

    #[test]
    fn restore_corrupt_reports_corrupt() {
        for text in ["{", "[]", "{}"] {
            let restored = restore(Some(text));
            assert_eq!(restored.prefs, PanelPrefs::default(), "{text}");
            assert_eq!(restored.repair, Some(PrefsRepair::Corrupt), "{text}");
        }
    }

    #[test]
    fn unknown_values_cost_only_their_own_field() {
        // A newer build may add an altitude or a binding form; opening an
        // older build must not wipe (and write back) everything else.
        let restored = restore(Some(
            r#"{"version":1,
                "appearance":{"dark":"plaid","light":"sunrise","density":7,"scheme":"dark"},
                "keybindings":{"palette":{"key":"mod+p"},"future":{"chord":[1]}},
                "typingSpeed":140}"#,
        ));
        assert_eq!(restored.repair, None);
        let prefs = restored.prefs;
        assert_eq!(prefs.appearance.dark, DarkAltitude::default());
        assert_eq!(prefs.appearance.light, LightAltitude::Sunrise);
        assert_eq!(prefs.appearance.density, Density::default());
        assert_eq!(prefs.appearance.scheme, Scheme::Dark);
        assert_eq!(
            prefs.keybindings.get("palette"),
            Some(&Binding::Key("mod+p".into()))
        );
        assert!(!prefs.keybindings.contains_key("future"));
        assert_eq!(prefs.typing_speed, 140);

        let wrong_shapes = restore(Some(
            r#"{"version":1,"appearance":5,"keybindings":[],"typingSpeed":140}"#,
        ));
        assert_eq!(wrong_shapes.repair, None);
        assert_eq!(wrong_shapes.prefs.appearance, Appearance::default());
        assert!(wrong_shapes.prefs.keybindings.is_empty());
        assert_eq!(wrong_shapes.prefs.typing_speed, 140);
    }

    #[test]
    fn restore_unknown_version_resets() {
        let restored = restore(Some(r#"{"version":9}"#));
        assert_eq!(restored.prefs, PanelPrefs::default());
        assert_eq!(restored.repair, Some(PrefsRepair::UnknownVersion(9)));
    }

    #[test]
    fn restore_ignores_unknown_fields() {
        let restored = restore(Some(
            r#"{"version":1,"future":true,"appearance":{"light":"sunrise","glow":3}}"#,
        ));
        assert_eq!(restored.repair, None);
        assert_eq!(restored.prefs.appearance.light, LightAltitude::Sunrise);
        assert_eq!(restored.prefs.appearance.scheme, Scheme::System);
    }

    #[test]
    fn roundtrip_keeps_overrides() {
        let mut prefs = PanelPrefs::default();
        set_binding(
            &mut prefs,
            "shell.palette",
            Some(Binding::Key("mod+j".into())),
        );
        set_binding(&mut prefs, "shell.settings", Some(Binding::Cleared));
        let json = prefs.to_json();
        assert!(
            json.contains(r#""shell.palette":{"key":"mod+j"}"#),
            "{json}"
        );
        assert!(json.contains(r#""shell.settings":"cleared""#), "{json}");
        let restored = restore(Some(&json));
        assert_eq!(restored.repair, None);
        assert_eq!(restored.prefs, prefs);
    }

    #[test]
    fn set_binding_none_restores_default() {
        let mut prefs = PanelPrefs::default();
        set_binding(&mut prefs, "shell.palette", Some(Binding::Cleared));
        set_binding(&mut prefs, "shell.palette", None);
        assert!(prefs.keybindings.is_empty());
    }

    #[test]
    fn typing_speed_defaults_and_repairs_only_its_field() {
        for (speed, expected) in [
            ("", 100),
            (r#", "typingSpeed": "slow""#, 100),
            (r#", "typingSpeed": 49"#, 100),
            (r#", "typingSpeed": 55"#, 100),
            (r#", "typingSpeed": 401"#, 100),
            (r#", "typingSpeed": 50"#, 50),
            (r#", "typingSpeed": 100"#, 100),
            (r#", "typingSpeed": 400"#, 400),
        ] {
            let stored = format!(r#"{{"version":1,"appearance":{{"dark":"pleiades"}}{speed}}}"#);
            let restored = restore(Some(&stored));
            let saved: serde_json::Value = serde_json::from_str(&restored.prefs.to_json()).unwrap();
            assert_eq!(saved["appearance"]["dark"], "pleiades");
            assert_eq!(saved["typingSpeed"], expected, "{stored}");
        }
    }

    #[test]
    fn set_appearance_accepts_known_axes_only() {
        let mut prefs = PanelPrefs::default();
        assert!(set_appearance(&mut prefs, "scheme", "dark"));
        assert!(set_appearance(&mut prefs, "light", "sunrise"));
        assert!(set_appearance(&mut prefs, "dark", "edgeOfLight"));
        assert!(set_appearance(&mut prefs, "translucency", "clear"));
        assert!(set_appearance(&mut prefs, "fontScale", "large"));
        assert!(set_appearance(&mut prefs, "pixelCompanion", "off"));
        assert_eq!(prefs.appearance.scheme, Scheme::Dark);
        assert_eq!(prefs.appearance.light, LightAltitude::Sunrise);
        assert_eq!(prefs.appearance.dark, DarkAltitude::EdgeOfLight);
        assert_eq!(prefs.appearance.translucency, Translucency::Clear);
        assert_eq!(prefs.appearance.font_scale, FontScale::Large);
        let before = prefs.clone();
        // A dark altitude cannot fill the light slot, and the old axes are gone.
        assert!(!set_appearance(&mut prefs, "light", "andromeda"));
        assert!(!set_appearance(&mut prefs, "accent", "ocean"));
        assert!(!set_appearance(&mut prefs, "mode", "dark"));
        assert!(!set_appearance(&mut prefs, "material", "liquid"));
        assert_eq!(prefs, before);
    }

    #[test]
    fn v1_prefs_migrate_every_legacy_value() {
        let read = |appearance: &str| {
            let restored = restore(Some(&format!(
                r#"{{"version":1,"appearance":{appearance}}}"#
            )));
            assert_eq!(restored.repair, None, "{appearance}");
            restored.prefs.appearance
        };
        for (legacy, scheme, dark, translucency) in [
            (
                r#"{"mode":"system"}"#,
                Scheme::System,
                DarkAltitude::Andromeda,
                Translucency::Frosted,
            ),
            (
                r#"{"mode":"light"}"#,
                Scheme::Light,
                DarkAltitude::Andromeda,
                Translucency::Frosted,
            ),
            (
                r#"{"mode":"dark"}"#,
                Scheme::Dark,
                DarkAltitude::Andromeda,
                Translucency::Frosted,
            ),
            (
                r#"{"mode":"glass"}"#,
                Scheme::Dark,
                DarkAltitude::Pleiades,
                Translucency::Clear,
            ),
            (
                r#"{"mode":"translucent"}"#,
                Scheme::Dark,
                DarkAltitude::Pleiades,
                Translucency::Clear,
            ),
            (
                r#"{"mode":"dark","material":"luxe"}"#,
                Scheme::Dark,
                DarkAltitude::Andromeda,
                Translucency::Frosted,
            ),
            (
                r#"{"mode":"light","material":"liquid"}"#,
                Scheme::Light,
                DarkAltitude::Andromeda,
                Translucency::Clear,
            ),
            (
                r#"{"material":"aurora","accent":"rose"}"#,
                Scheme::System,
                DarkAltitude::Andromeda,
                Translucency::Clear,
            ),
            (
                r#"{"mode":"neon","material":7}"#,
                Scheme::System,
                DarkAltitude::Andromeda,
                Translucency::Frosted,
            ),
        ] {
            let appearance = read(legacy);
            assert_eq!(appearance.scheme, scheme, "{legacy}");
            assert_eq!(appearance.light, LightAltitude::CloudLine, "{legacy}");
            assert_eq!(appearance.dark, dark, "{legacy}");
            assert_eq!(appearance.translucency, translucency, "{legacy}");
        }
        // The new shape wins over legacy fields written alongside it.
        let both =
            read(r#"{"mode":"glass","scheme":"light","dark":"karmanLine","translucency":"solid"}"#);
        assert_eq!(
            (both.scheme, both.dark, both.translucency),
            (Scheme::Light, DarkAltitude::KarmanLine, Translucency::Solid)
        );
        // Migrated preferences are written back in the new shape only.
        let saved: serde_json::Value = serde_json::from_str(
            &restore(Some(
                r#"{"version":1,"appearance":{"mode":"glass","accent":"ocean"}}"#,
            ))
            .prefs
            .to_json(),
        )
        .unwrap();
        for legacy in ["mode", "material", "accent"] {
            assert!(saved["appearance"].get(legacy).is_none(), "{legacy}");
        }
        assert_eq!(saved["appearance"]["dark"], "pleiades");
    }
}

#[cfg(test)]
mod appearance_tests {
    use super::*;
    use serde_json::json;

    fn edit(input: &str) -> Edit {
        match parse_config(input, Surface::Tui).unwrap().unwrap() {
            ConfigAction::Edit(edit) => edit,
            action => panic!("expected edit, got {action:?}"),
        }
    }

    #[test]
    fn appearance_command_boundaries() {
        assert!(parse_config("/configuration", Surface::Tui).is_none());
        assert!(parse_config("/themes", Surface::Desktop).is_none());
        assert!(parse_config("/config font tui size 49", Surface::Tui)
            .unwrap()
            .is_err());
        for target in ["desktop", "tui"] {
            for invalid in ["7", "-1", "8.0", "14.5", "49", "256", "14 px", "+8"] {
                let input = format!("/config font {target} size {invalid}");
                assert!(
                    parse_config(&input, Surface::Desktop).unwrap().is_err(),
                    "{input}"
                );
            }
            for size in [8, 16, 48] {
                let input = format!("/config font {target} size {size}");
                let mut prefs = AppearancePrefs::default();
                apply_edit(&mut prefs, edit(&input)).unwrap();
                if target == "desktop" {
                    assert_eq!(prefs.desktop.size.unwrap().factor(), size as f32 / 16.0);
                } else {
                    assert_eq!(prefs.tui.size.unwrap().get(), size);
                }
            }
        }
        for invalid in [
            "\"\"",
            "\"   \"",
            "a,b",
            "A\nB",
            "A\tB",
            "A\0",
            "\"A",
            "A\"",
            "\"A\" B",
            "\"a\"\"b\"",
            &"字".repeat(129),
        ] {
            let input = format!("/config font desktop family {invalid}");
            assert!(
                parse_config(&input, Surface::Desktop).unwrap().is_err(),
                "{input:?}"
            );
        }
        for family in ["MiXeD 中文 UI", &"字".repeat(128)] {
            let cmd = format!(" /CoNfIg FoNd DesKTOP FamiLy \"{family}\" ");
            assert_eq!(
                serde_json::to_value(edit(&cmd)).unwrap(),
                json!({"op":"family","target":"desktop","value":family})
            );
        }
    }

    #[test]
    fn appearance_picker_and_shortcuts() {
        for (input, browse) in [
            ("/config", Browse::Root),
            ("/config font", Browse::Font),
            ("/config theme", Browse::Theme),
            ("/config font tui", Browse::Typography(Surface::Tui)),
            (
                "/config font desktop family",
                Browse::Family(Surface::Desktop),
            ),
            ("/config font tui size", Browse::Size(Surface::Tui)),
            ("/config theme desktop", Browse::Palette(Surface::Desktop)),
            ("/theme list", Browse::Palette(Surface::Tui)),
        ] {
            let action = parse_config(input, Surface::Tui).unwrap().unwrap();
            assert_eq!(action, ConfigAction::Browse(browse));
            assert_eq!(
                serde_json::from_value::<ConfigAction>(serde_json::to_value(&action).unwrap())
                    .unwrap(),
                action
            );
        }
        assert_eq!(
            parse_config("/THEME Reload", Surface::Tui),
            Some(Ok(ConfigAction::ReloadTui))
        );
        assert_eq!(
            parse_config("/theme dark", Surface::Desktop),
            Some(Ok(ConfigAction::Edit(edit("/config theme desktop dark"))))
        );
        assert_eq!(edit("/theme linen"), edit("/config theme tui linen"));
        for input in [
            "/config other",
            "/config font browser",
            "/config font tui reset extra",
            "/config theme desktop light andromeda",
            "/config theme tui ../mine",
            "/theme reload extra",
        ] {
            assert!(parse_config(input, Surface::Tui).unwrap().is_err());
        }
    }

    #[test]
    fn appearance_edit_json_checks_each_domain() {
        for invalid in [
            json!({"op":"family","target":"desktop","value":""}),
            json!({"op":"family","target":"tui","value":"a,b"}),
            json!({"op":"family","target":"desktop","value":"a\n"}),
            json!({"op":"family","target":"desktop","value":"字".repeat(129)}),
            json!({"op":"desktopSize","value":{"custom":7}}),
            json!({"op":"tuiSize","value":49}),
            json!({"op":"tuiSize","value":8.5}),
            json!({"op":"tuiSize","value":"large"}),
            json!({"op":"tuiTheme","value":"../mine"}),
            json!({"op":"light","value":"andromeda"}),
            json!({"op":"scheme","value":"light","target":"tui"}),
        ] {
            assert!(
                serde_json::from_value::<Edit>(invalid.clone()).is_err(),
                "{invalid}"
            );
        }
    }

    #[test]
    fn appearance_edits_preserve_unrelated_fields() {
        let mut prefs = AppearancePrefs::default();
        for cmd in [
            "/config font desktop family Microsoft YaHei UI",
            "/config font desktop size 15",
            "/config font tui family Mono",
            "/config font tui size 14",
            "/config theme desktop dark orionNebula",
            "/config theme desktop light sunrise",
            "/config theme tui jade",
        ] {
            let action = edit(cmd);
            assert_eq!(
                serde_json::from_value::<Edit>(serde_json::to_value(&action).unwrap()).unwrap(),
                action
            );
            apply_edit(&mut prefs, action).unwrap();
        }
        assert_eq!(prefs.desktop.scheme, Scheme::Light);
        assert_eq!(prefs.desktop.dark, DarkAltitude::OrionNebula);
        assert_eq!(prefs.desktop.light, LightAltitude::Sunrise);
        assert_eq!(
            prefs.desktop.family.as_ref().unwrap().as_str(),
            "Microsoft YaHei UI"
        );
        assert_eq!(prefs.tui.theme.as_str(), "jade");
        let mut expected = prefs.clone();
        expected.desktop.scheme = Scheme::System;
        apply_edit(&mut prefs, edit("/config theme desktop system")).unwrap();
        assert_eq!(prefs, expected);
        expected.desktop.family = None;
        apply_edit(&mut prefs, edit("/config font desktop family system")).unwrap();
        assert_eq!(prefs, expected);
        expected.tui.size = None;
        apply_edit(&mut prefs, edit("/config font tui size system")).unwrap();
        assert_eq!(prefs, expected);
        expected.tui.family = None;
        apply_edit(&mut prefs, edit("/config font tui reset")).unwrap();
        assert_eq!(prefs, expected);
        expected.desktop.light = LightAltitude::default();
        expected.desktop.dark = DarkAltitude::default();
        apply_edit(&mut prefs, edit("/config theme desktop reset")).unwrap();
        assert_eq!(prefs, expected);
        apply_edit(&mut prefs, edit("/config theme tui reset")).unwrap();
        assert_eq!(prefs.tui.theme.as_str(), "amber");
    }

    #[test]
    fn shared_palette_validates_and_resolves_community_json() {
        let json = r##"{"schemaVersion":1,"name":"linen","extends":"paper","colors":{"accent":"#123456","toolOk":42},"chrome":{"userBg":"terminal"}}"##;
        let data = parse_palette("linen", json).unwrap();
        assert!(data.light);
        assert_eq!(data.chrome.user_bg, tui_theme::ColorSpec::Terminal);
        assert!(parse_palette("other", json).is_err());
        for bad in [
            json.replace("paper", "community"),
            json.replace("#123456", "blue"),
            json.replace("42", "256"),
            json.replace("toolOk", "unknown"),
        ] {
            assert!(parse_palette("linen", &bad).is_err());
        }
    }
}
