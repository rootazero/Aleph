//! Shared native theme parser. Rendering stays in the terminal client.
use crate::transcript::{SemanticColor, ALL_SEMANTIC_COLORS};
use serde::Deserialize;
use std::{fs, io::Read, path::Path};
pub const MAX_THEME_BYTES: u64 = 128 * 1024;
pub const BUILTIN_NAMES: &[&str] = &["amber", "tide", "jade", "iris", "paper"];
pub const LEGACY_NAMES: &[&str] = &["dark", "light", "terminal"];
/// The named built-in palettes and compatibility aliases.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Preset {
    #[default]
    Amber,
    Tide,
    Jade,
    Iris,
    Paper,
    /// Compatibility alias for Amber.
    Dark,
    /// Compatibility alias for Paper.
    Light,
    Terminal,
    /// A validated community theme.
    Custom,
}

impl Preset {
    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "amber" => Some(Self::Amber),
            "tide" => Some(Self::Tide),
            "jade" => Some(Self::Jade),
            "iris" => Some(Self::Iris),
            "paper" => Some(Self::Paper),
            "dark" => Some(Self::Dark),
            "light" => Some(Self::Light),
            "terminal" => Some(Self::Terminal),
            _ => None,
        }
    }

    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Amber => "amber",
            Self::Tide => "tide",
            Self::Jade => "jade",
            Self::Iris => "iris",
            Self::Paper => "paper",
            Self::Dark => "dark",
            Self::Light => "light",
            Self::Terminal => "terminal",
            Self::Custom => "custom",
        }
    }

    pub const ALL: &'static [Self] = &[
        Self::Amber,
        Self::Tide,
        Self::Jade,
        Self::Iris,
        Self::Paper,
        Self::Dark,
        Self::Light,
        Self::Terminal,
    ];

    #[must_use]
    pub fn choices() -> String {
        BUILTIN_NAMES.join(" | ")
    }

    #[must_use]
    pub fn builtin_name(self) -> Option<&'static str> {
        match self {
            Self::Amber | Self::Dark => Some("amber"),
            Self::Tide => Some("tide"),
            Self::Jade => Some("jade"),
            Self::Iris => Some("iris"),
            Self::Paper | Self::Light => Some("paper"),
            Self::Terminal | Self::Custom => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ColorSpec {
    Rgb(u8, u8, u8),
    Indexed(u8),
    Terminal,
}

impl ColorSpec {
    fn parse_json(value: JsonColor) -> Result<Self, String> {
        match value {
            JsonColor::Number(index) => Ok(Self::Indexed(index)),
            JsonColor::String(value) if value == "terminal" => Ok(Self::Terminal),
            JsonColor::String(value) => {
                let bytes = value.as_bytes();
                if bytes.len() != 7 || bytes.first() != Some(&b'#') {
                    return Err(format!(
                        "invalid color {value:?}; use #rrggbb, terminal, or 0..255"
                    ));
                }
                let parse = |part: Option<&[u8]>| {
                    part.and_then(|p| std::str::from_utf8(p).ok())
                        .and_then(|s| u8::from_str_radix(s, 16).ok())
                };
                match (
                    parse(bytes.get(1..3)),
                    parse(bytes.get(3..5)),
                    parse(bytes.get(5..7)),
                ) {
                    (Some(r), Some(g), Some(b)) => Ok(Self::Rgb(r, g, b)),
                    _ => Err(format!(
                        "invalid color {value:?}; use #rrggbb, terminal, or 0..255"
                    )),
                }
            }
        }
    }

    pub fn rgb(&self) -> Option<(u8, u8, u8)> {
        match self {
            Self::Rgb(r, g, b) => Some((*r, *g, *b)),
            Self::Indexed(_) | Self::Terminal => None,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
enum JsonColor {
    String(String),
    Number(u8),
}

// Missing optional fields inherit; an explicitly present null is a malformed value.
fn present<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

#[derive(Debug, Deserialize, Default)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ColorOverrides {
    #[serde(default, deserialize_with = "present")]
    fg: Option<JsonColor>,
    #[serde(default, deserialize_with = "present")]
    dim: Option<JsonColor>,
    #[serde(default, deserialize_with = "present")]
    accent: Option<JsonColor>,
    #[serde(default, deserialize_with = "present")]
    prompt: Option<JsonColor>,
    #[serde(default, deserialize_with = "present")]
    user_bar: Option<JsonColor>,
    #[serde(default, deserialize_with = "present")]
    tool_pending: Option<JsonColor>,
    #[serde(default, deserialize_with = "present")]
    tool_running: Option<JsonColor>,
    #[serde(default, deserialize_with = "present")]
    tool_ok: Option<JsonColor>,
    #[serde(default, deserialize_with = "present")]
    tool_err: Option<JsonColor>,
    #[serde(default, deserialize_with = "present")]
    tool_rail: Option<JsonColor>,
    #[serde(default, deserialize_with = "present")]
    diff_add: Option<JsonColor>,
    #[serde(default, deserialize_with = "present")]
    diff_del: Option<JsonColor>,
    #[serde(default, deserialize_with = "present")]
    diff_ctx: Option<JsonColor>,
    #[serde(default, deserialize_with = "present")]
    diff_gutter: Option<JsonColor>,
    #[serde(default, deserialize_with = "present")]
    admonition_note: Option<JsonColor>,
    #[serde(default, deserialize_with = "present")]
    admonition_tip: Option<JsonColor>,
    #[serde(default, deserialize_with = "present")]
    admonition_important: Option<JsonColor>,
    #[serde(default, deserialize_with = "present")]
    admonition_warning: Option<JsonColor>,
    #[serde(default, deserialize_with = "present")]
    admonition_caution: Option<JsonColor>,
    #[serde(default, deserialize_with = "present")]
    code_border: Option<JsonColor>,
    #[serde(default, deserialize_with = "present")]
    link: Option<JsonColor>,
    #[serde(default, deserialize_with = "present")]
    context_ok: Option<JsonColor>,
    #[serde(default, deserialize_with = "present")]
    context_warn: Option<JsonColor>,
    #[serde(default, deserialize_with = "present")]
    context_danger: Option<JsonColor>,
    #[serde(default, deserialize_with = "present")]
    cost: Option<JsonColor>,
    #[serde(default, deserialize_with = "present")]
    spinner: Option<JsonColor>,
}

impl ColorOverrides {
    fn get(&self, role: SemanticColor) -> Option<&JsonColor> {
        match role {
            SemanticColor::Fg => self.fg.as_ref(),
            SemanticColor::Dim => self.dim.as_ref(),
            SemanticColor::Accent => self.accent.as_ref(),
            SemanticColor::Prompt => self.prompt.as_ref(),
            SemanticColor::UserBar => self.user_bar.as_ref(),
            SemanticColor::ToolPending => self.tool_pending.as_ref(),
            SemanticColor::ToolRunning => self.tool_running.as_ref(),
            SemanticColor::ToolOk => self.tool_ok.as_ref(),
            SemanticColor::ToolErr => self.tool_err.as_ref(),
            SemanticColor::ToolRail => self.tool_rail.as_ref(),
            SemanticColor::DiffAdd => self.diff_add.as_ref(),
            SemanticColor::DiffDel => self.diff_del.as_ref(),
            SemanticColor::DiffCtx => self.diff_ctx.as_ref(),
            SemanticColor::DiffGutter => self.diff_gutter.as_ref(),
            SemanticColor::AdmonitionNote => self.admonition_note.as_ref(),
            SemanticColor::AdmonitionTip => self.admonition_tip.as_ref(),
            SemanticColor::AdmonitionImportant => self.admonition_important.as_ref(),
            SemanticColor::AdmonitionWarning => self.admonition_warning.as_ref(),
            SemanticColor::AdmonitionCaution => self.admonition_caution.as_ref(),
            SemanticColor::CodeBorder => self.code_border.as_ref(),
            SemanticColor::Link => self.link.as_ref(),
            SemanticColor::ContextOk => self.context_ok.as_ref(),
            SemanticColor::ContextWarn => self.context_warn.as_ref(),
            SemanticColor::ContextDanger => self.context_danger.as_ref(),
            SemanticColor::Cost => self.cost.as_ref(),
            SemanticColor::Spinner => self.spinner.as_ref(),
        }
    }
}

#[derive(Debug, Deserialize, Default)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ChromeOverrides {
    #[serde(default, deserialize_with = "present")]
    background: Option<JsonColor>,
    #[serde(default, deserialize_with = "present")]
    surface: Option<JsonColor>,
    #[serde(default, deserialize_with = "present")]
    selection_bg: Option<JsonColor>,
    #[serde(default, deserialize_with = "present")]
    user_bg: Option<JsonColor>,
    #[serde(default, deserialize_with = "present")]
    border: Option<JsonColor>,
    #[serde(default, deserialize_with = "present")]
    border_focused: Option<JsonColor>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ThemeDocument {
    #[serde(rename = "schemaVersion")]
    schema_version: u8,
    name: String,
    #[serde(default, deserialize_with = "present")]
    light: Option<bool>,
    #[serde(default, deserialize_with = "present")]
    extends: Option<String>,
    #[serde(default)]
    colors: ColorOverrides,
    #[serde(default)]
    chrome: ChromeOverrides,
}

#[derive(Debug, Clone)]
pub struct ChromeData {
    pub background: ColorSpec,
    pub surface: ColorSpec,
    pub selection_bg: ColorSpec,
    pub user_bg: ColorSpec,
    pub border: ColorSpec,
    pub border_focused: ColorSpec,
}

#[derive(Debug, Clone)]
pub struct PaletteData {
    pub name: String,
    pub colors: Vec<ColorSpec>,
    pub chrome: ChromeData,
    pub light: bool,
}

impl PaletteData {
    pub fn role(&self, role: SemanticColor) -> &ColorSpec {
        let idx = role_index(role);
        self.colors.get(idx).unwrap_or(&ColorSpec::Terminal)
    }
}

fn role_index(role: SemanticColor) -> usize {
    ALL_SEMANTIC_COLORS
        .iter()
        .position(|candidate| *candidate == role)
        .unwrap_or(0)
}

fn parse_color(value: Option<JsonColor>, field: &str) -> Result<Option<ColorSpec>, String> {
    value
        .map(|value| ColorSpec::parse_json(value).map_err(|error| format!("{field}: {error}")))
        .transpose()
}

fn parse_document(text: &str, requested_name: &str) -> Result<ThemeDocument, String> {
    let document: ThemeDocument =
        serde_json::from_str(text).map_err(|error| format!("invalid theme JSON: {error}"))?;
    if document.schema_version != 1 {
        return Err(format!(
            "unsupported schemaVersion {}; expected 1",
            document.schema_version
        ));
    }
    if document.name != requested_name {
        return Err(format!(
            "theme name {:?} does not match requested name {:?}",
            document.name, requested_name
        ));
    }
    Ok(document)
}

fn resolve_document(
    document: ThemeDocument,
    base: Option<&PaletteData>,
) -> Result<PaletteData, String> {
    let mut colors = base.map(|data| data.colors.clone()).unwrap_or_default();
    if colors.is_empty() {
        colors = vec![ColorSpec::Terminal; ALL_SEMANTIC_COLORS.len()];
    }
    for role in ALL_SEMANTIC_COLORS {
        if let Some(value) = document.colors.get(*role) {
            let idx = role_index(*role);
            let parsed = ColorSpec::parse_json(value.clone())?;
            if let Some(slot) = colors.get_mut(idx) {
                *slot = parsed;
            }
        } else if base.is_none() {
            return Err(format!("missing semantic color {role:?}"));
        }
    }

    let base_chrome = base
        .map(|data| data.chrome.clone())
        .unwrap_or_else(|| ChromeData {
            background: ColorSpec::Terminal,
            surface: ColorSpec::Terminal,
            selection_bg: ColorSpec::Terminal,
            user_bg: ColorSpec::Terminal,
            border: ColorSpec::Terminal,
            border_focused: ColorSpec::Terminal,
        });
    let mut chrome = base_chrome;
    {
        let overrides = document.chrome;
        chrome.background =
            parse_color(overrides.background, "chrome.background")?.unwrap_or(chrome.background);
        chrome.surface =
            parse_color(overrides.surface, "chrome.surface")?.unwrap_or(chrome.surface);
        chrome.selection_bg = parse_color(overrides.selection_bg, "chrome.selectionBg")?
            .unwrap_or(chrome.selection_bg);
        chrome.user_bg = parse_color(overrides.user_bg, "chrome.userBg")?.unwrap_or(chrome.user_bg);
        chrome.border = parse_color(overrides.border, "chrome.border")?.unwrap_or(chrome.border);
        chrome.border_focused = parse_color(overrides.border_focused, "chrome.borderFocused")?
            .unwrap_or(chrome.border_focused);
    }
    let light = document.light.unwrap_or_else(|| {
        chrome
            .background
            .rgb()
            .map(|(r, g, b)| {
                u32::from(r) * 299 + u32::from(g) * 587 + u32::from(b) * 114 >= 150_000
            })
            .unwrap_or_else(|| base.is_some_and(|data| data.light))
    });
    Ok(PaletteData {
        name: document.name,
        colors,
        chrome,
        light,
    })
}

fn builtin_text(name: &str) -> Option<&'static str> {
    match name {
        "amber" => Some(include_str!("../../../../interfaces/tui/themes/amber.json")),
        "tide" => Some(include_str!("../../../../interfaces/tui/themes/tide.json")),
        "jade" => Some(include_str!("../../../../interfaces/tui/themes/jade.json")),
        "iris" => Some(include_str!("../../../../interfaces/tui/themes/iris.json")),
        "paper" => Some(include_str!("../../../../interfaces/tui/themes/paper.json")),
        _ => None,
    }
}

pub fn builtin_data(name: &str) -> Result<PaletteData, String> {
    let text = builtin_text(name).ok_or_else(|| format!("unknown built-in theme {name:?}"))?;
    let document = parse_document(text, name)?;
    resolve_document(document, None)
}

pub fn validate_name(name: &str) -> Result<(), String> {
    if matches!(name, "list" | "reload") {
        return Err(format!("reserved theme command name {name:?}"));
    }
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes.len() > 64 || !bytes.first().is_some_and(u8::is_ascii_lowercase) {
        return Err("theme names must match [a-z][a-z0-9-]{0,63}".to_owned());
    }
    if !bytes
        .iter()
        .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'-')
    {
        return Err("theme names must match [a-z][a-z0-9-]{0,63}".to_owned());
    }
    Ok(())
}

pub fn read_bounded(path: &Path) -> Result<String, String> {
    let meta = fs::metadata(path).map_err(|error| format!("cannot read theme file: {error}"))?;
    if !meta.is_file() {
        return Err("theme path must be a regular file".into());
    }
    let size = meta.len();
    if size > MAX_THEME_BYTES {
        return Err("theme file exceeds 128 KiB".to_owned());
    }
    let file = fs::File::open(path).map_err(|error| format!("cannot read theme file: {error}"))?;
    if !file
        .metadata()
        .map_err(|error| error.to_string())?
        .is_file()
    {
        return Err("theme path must be a regular file".to_owned());
    }
    let mut bytes = Vec::new();
    file.take(MAX_THEME_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("cannot read theme file: {error}"))?;
    if bytes.len() as u64 > MAX_THEME_BYTES {
        return Err("theme file exceeds 128 KiB".to_owned());
    }
    String::from_utf8(bytes).map_err(|error| format!("theme must be UTF-8: {error}"))
}

/// Load a named built-in or community theme from an Aleph home directory.
/// Built-ins cannot be shadowed by a community file.
pub fn load_data(root: &Path, name: &str) -> Result<(Preset, Option<PaletteData>), String> {
    validate_name(name)?;
    if let Some(preset) = Preset::parse(name) {
        if preset == Preset::Terminal {
            return Ok((preset, None));
        }
        if let Some(builtin) = preset.builtin_name() {
            let data = builtin_data(builtin)?;
            return Ok((preset, Some(data)));
        }
    }
    if LEGACY_NAMES.contains(&name) || BUILTIN_NAMES.contains(&name) {
        return Err(format!("reserved built-in theme name {name:?}"));
    }
    let path = root.join("themes").join(format!("{name}.json"));
    let text = read_bounded(&path)?;
    let document = parse_document(&text, name)?;
    let extends = document
        .extends
        .clone()
        .unwrap_or_else(|| "amber".to_owned());
    validate_name(&extends)?;
    let base_name = Preset::parse(&extends)
        .and_then(Preset::builtin_name)
        .ok_or_else(|| format!("theme {name:?} may extend only a built-in theme"))?;
    let base = builtin_data(base_name)?;
    let data = resolve_document(document, Some(&base))?;
    Ok((Preset::Custom, Some(data)))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_loadable_themes_pass() {
        let home = std::path::Path::new(".");
        for name in ["amber", "terminal", "jade", "light"] {
            assert!(load_data(home, name).is_ok());
        }
        for name in ["../jade", "missing-test-theme", "reload"] {
            assert!(load_data(home, name).is_err());
        }
    }
}
