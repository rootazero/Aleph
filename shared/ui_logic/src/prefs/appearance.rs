//! Panel appearance values and NSH theme tokens.
//!
//! The Panel paints one of ten "altitude" gradients behind translucent panes.
//! Each altitude is a constant table (four gradient stops plus the surface
//! colours derived from them), and `theme_tokens` turns the chosen light and
//! dark altitudes into one NSH theme carrying both colour schemes.

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use super::config::{validate_family, validate_points, TextSize};
use crate::transcript::SemanticColor;

/// Which colour scheme the Panel shows. `System` follows the OS natively.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Scheme {
    #[default]
    System,
    Light,
    Dark,
}

/// Altitudes bright enough to carry dark text: the light scheme's grounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LightAltitude {
    Sunrise,
    #[default]
    CloudLine,
    Cruising,
}

/// Altitudes deep enough to carry light text: the dark scheme's grounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DarkAltitude {
    Stratosphere,
    KarmanLine,
    LowOrbit,
    Pleiades,
    OrionNebula,
    #[default]
    Andromeda,
    EdgeOfLight,
}

/// How much of the ground shows through the panes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Translucency {
    Solid,
    #[default]
    Frosted,
    Clear,
}

/// Whether the renderer blurs what lies behind a pane. Without blur the
/// ground's detail competes with text, so panes become more opaque.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backdrop {
    Blurred,
    Unblurred,
}

/// One altitude's constant colours, all `#RRGGBB`.
///
/// `stops` are the reference gradient, top to bottom (180°). The surface
/// colours were derived from them offline and are held by the contrast test:
/// light panes are white; dark panes are the bottom stop mixed 62 % toward
/// `#05070F`; `primary` and `muted_foreground` keep the hue of the most
/// chromatic stop (OKLCH) at the lightness that clears contrast over every
/// translucency.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AltitudeColors {
    pub name: &'static str,
    /// First legible ground opacity plus rounding margin, checked against the palette.
    pub veil: u8,
    pub height: &'static str,
    pub stops: [&'static str; 4],
    pub pane: &'static str,
    pub foreground: &'static str,
    pub muted_foreground: &'static str,
    pub primary: &'static str,
    pub on_primary: &'static str,
}

const LIGHT_PANE: &str = "#FFFFFF";
const LIGHT_INK: &str = "#16181D";
const DARK_INK: &str = "#F2F5FA";
/// Text on the light primaries of the dark altitudes.
const NIGHT_INK: &str = "#0B1020";

impl LightAltitude {
    pub const ALL: [Self; 3] = [Self::Sunrise, Self::CloudLine, Self::Cruising];

    #[must_use]
    pub const fn colors(self) -> &'static AltitudeColors {
        match self {
            Self::Sunrise => &AltitudeColors {
                name: "Sunrise",
                veil: 163,
                height: "0 m",
                stops: ["#FEE2CE", "#FDD2C7", "#FCA3A4", "#E78DA5"],
                pane: LIGHT_PANE,
                foreground: LIGHT_INK,
                muted_foreground: "#6E5B5F",
                primary: "#AF5570",
                on_primary: "#FFFFFF",
            },
            Self::CloudLine => &AltitudeColors {
                name: "Cloud Line",
                veil: 159,
                height: "2 km",
                stops: ["#B7E3FB", "#ABE0FD", "#B7CAFA", "#E4C3EA"],
                pane: LIGHT_PANE,
                foreground: LIGHT_INK,
                muted_foreground: "#636978",
                primary: "#556FBA",
                on_primary: "#FFFFFF",
            },
            Self::Cruising => &AltitudeColors {
                name: "Cruising",
                veil: 165,
                height: "11 km",
                stops: ["#64C5FC", "#59BEFD", "#4B9EF4", "#3A86EB"],
                pane: LIGHT_PANE,
                foreground: LIGHT_INK,
                muted_foreground: "#4E5865",
                primary: "#2B6CC3",
                on_primary: "#FFFFFF",
            },
        }
    }
}

impl DarkAltitude {
    pub const ALL: [Self; 7] = [
        Self::Stratosphere,
        Self::KarmanLine,
        Self::LowOrbit,
        Self::Pleiades,
        Self::OrionNebula,
        Self::Andromeda,
        Self::EdgeOfLight,
    ];

    #[must_use]
    pub const fn colors(self) -> &'static AltitudeColors {
        match self {
            Self::Stratosphere => &AltitudeColors {
                name: "Stratosphere",
                veil: 168,
                height: "50 km",
                stops: ["#6F96F0", "#628DEC", "#626ACE", "#4854B7"],
                pane: "#1E244F",
                foreground: DARK_INK,
                muted_foreground: "#C2C7D8",
                primary: "#A3B8FF",
                on_primary: NIGHT_INK,
            },
            Self::KarmanLine => &AltitudeColors {
                name: "Kármán Line",
                veil: 144,
                height: "100 km",
                stops: ["#21569E", "#174A8D", "#123E82", "#0D306F"],
                pane: "#081733",
                foreground: DARK_INK,
                muted_foreground: "#949FAE",
                primary: "#5D94E1",
                on_primary: NIGHT_INK,
            },
            Self::LowOrbit => &AltitudeColors {
                name: "Low Orbit",
                veil: 140,
                height: "400 km",
                stops: ["#1C458E", "#113B7D", "#102C6A", "#0E235E"],
                pane: "#08122D",
                foreground: DARK_INK,
                muted_foreground: "#8C95A5",
                primary: "#5C8AD9",
                on_primary: NIGHT_INK,
            },
            Self::Pleiades => &AltitudeColors {
                name: "Pleiades",
                veil: 133,
                height: "444 ly",
                stops: ["#443784", "#322B71", "#252266", "#1C1B5A"],
                pane: "#0E0F2C",
                foreground: DARK_INK,
                muted_foreground: "#9191A2",
                primary: "#867ED2",
                on_primary: NIGHT_INK,
            },
            Self::OrionNebula => &AltitudeColors {
                name: "Orion Nebula",
                veil: 137,
                height: "1,344 ly",
                stops: ["#5C3976", "#4E2F6A", "#2A1E56", "#1D164D"],
                pane: "#0E0D27",
                foreground: DARK_INK,
                muted_foreground: "#98909F",
                primary: "#A177C3",
                on_primary: NIGHT_INK,
            },
            Self::Andromeda => &AltitudeColors {
                name: "Andromeda",
                veil: 117,
                height: "2.5 Mly",
                stops: ["#283167", "#19234F", "#0A1845", "#061242"],
                pane: "#050B22",
                foreground: DARK_INK,
                muted_foreground: "#868B9B",
                primary: "#6B7CC9",
                on_primary: NIGHT_INK,
            },
            Self::EdgeOfLight => &AltitudeColors {
                name: "Edge of Light",
                veil: 44,
                height: "13.8 Bly",
                stops: ["#0D1D46", "#051333", "#02102F", "#000B29"],
                pane: "#030919",
                foreground: DARK_INK,
                muted_foreground: "#7C8493",
                primary: "#5E7FC9",
                on_primary: NIGHT_INK,
            },
        }
    }
}

/// Text size.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FontScale {
    Compact, // 90%
    #[default]
    Default, // 100%
    Cozy,    // 110%
    Large,   // 125%
    Largest, // 140%
}

impl FontScale {
    pub const ALL: [Self; 5] = [
        Self::Compact,
        Self::Default,
        Self::Cozy,
        Self::Large,
        Self::Largest,
    ];

    /// CSS multiplier applied to the root font-size knob.
    #[must_use]
    pub const fn css_value(self) -> &'static str {
        match self {
            Self::Compact => "0.9",
            Self::Default => "1",
            Self::Cozy => "1.1",
            Self::Large => "1.25",
            Self::Largest => "1.4",
        }
    }

    /// The same multiplier as a number, for hosts that take a scale factor.
    #[must_use]
    pub const fn factor(self) -> f32 {
        match self {
            Self::Compact => 0.9,
            Self::Default => 1.0,
            Self::Cozy => 1.1,
            Self::Large => 1.25,
            Self::Largest => 1.4,
        }
    }

    /// Read the browser Panel's stored multiplier; anything else is the default.
    #[must_use]
    pub fn from_storage(raw: Option<&str>) -> Self {
        match raw {
            Some("0.9") => Self::Compact,
            Some("1.1") => Self::Cozy,
            Some("1.25") => Self::Large,
            Some("1.4") => Self::Largest,
            _ => Self::Default,
        }
    }
}

/// Corner-radius density.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Roundness {
    Sharp,  // 0×  — square corners
    Slight, // 0.5×
    #[default]
    Default, // 1×
    Round,  // 1.5×
    Extra,  // 2×
}

impl Roundness {
    pub const ALL: [Self; 5] = [
        Self::Sharp,
        Self::Slight,
        Self::Default,
        Self::Round,
        Self::Extra,
    ];

    /// CSS multiplier applied to the radius tokens.
    #[must_use]
    pub const fn css_value(self) -> &'static str {
        match self {
            Self::Sharp => "0",
            Self::Slight => "0.5",
            Self::Default => "1",
            Self::Round => "1.5",
            Self::Extra => "2",
        }
    }

    /// The same multiplier as a number.
    #[must_use]
    pub const fn factor(self) -> f32 {
        match self {
            Self::Sharp => 0.0,
            Self::Slight => 0.5,
            Self::Default => 1.0,
            Self::Round => 1.5,
            Self::Extra => 2.0,
        }
    }

    /// Read the browser Panel's stored multiplier; anything else is the default.
    #[must_use]
    pub fn from_storage(raw: Option<&str>) -> Self {
        match raw {
            Some("0") => Self::Sharp,
            Some("0.5") => Self::Slight,
            Some("1.5") => Self::Round,
            Some("2") => Self::Extra,
            _ => Self::Default,
        }
    }
}

/// Whitespace compactness. `Compact` is the default.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Density {
    #[default]
    Compact, // 1×
    Cozy,     // 1.13×
    Spacious, // 1.25×
}

impl Density {
    pub const ALL: [Self; 3] = [Self::Compact, Self::Cozy, Self::Spacious];

    /// CSS multiplier applied to the `--spacing` base.
    #[must_use]
    pub const fn css_value(self) -> &'static str {
        match self {
            Self::Compact => "1",
            Self::Cozy => "1.13",
            Self::Spacious => "1.25",
        }
    }

    /// Read the browser Panel's stored multiplier; anything else is the default.
    #[must_use]
    pub fn from_storage(raw: Option<&str>) -> Self {
        match raw {
            Some("1.13") => Self::Cozy,
            Some("1.25") => Self::Spacious,
            _ => Self::Compact,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PixelCompanion {
    #[default]
    On,
    Off,
}

/// Appearance preferences stored by the Panel.
///
/// Reading goes through [`StoredAppearance`], which also accepts round two's
/// `mode` / `material` / `accent` fields under the same storage version.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", from = "StoredAppearance")]
pub struct Appearance {
    pub scheme: Scheme,
    pub light: LightAltitude,
    pub dark: DarkAltitude,
    pub translucency: Translucency,
    pub font_scale: FontScale,
    /// Legacy `default` follows the OS. Only an explicit 100% needs this bit.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub font_scale_explicit: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font_family: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font_size: Option<u8>,
    pub roundness: Roundness,
    pub density: Density,
    pub pixel_companion: PixelCompanion,
}

impl Appearance {
    #[must_use]
    pub fn text_size(&self) -> TextSize {
        match self.font_size {
            Some(points) => TextSize::Points(points),
            None if self.font_scale_explicit || self.font_scale != FontScale::Default => {
                TextSize::Scale(self.font_scale)
            }
            None => TextSize::System,
        }
    }

    pub(super) fn set_text_size(&mut self, size: TextSize) {
        self.font_scale_explicit = size == TextSize::Scale(FontScale::Default);
        (self.font_size, self.font_scale) = match size {
            TextSize::System => (None, FontScale::Default),
            TextSize::Scale(scale) => (None, scale),
            TextSize::Points(points) => (Some(points), FontScale::Default),
        };
    }
}

/// Every field an `appearance` object has ever carried. New fields win over
/// legacy ones. Every axis is read on its own: a value this build does not
/// know (say, an altitude a newer build added) falls back to that axis's
/// default and leaves the other axes and preferences as stored.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct StoredAppearance {
    #[serde(deserialize_with = "super::lenient")]
    scheme: Option<Scheme>,
    #[serde(deserialize_with = "super::lenient")]
    light: Option<LightAltitude>,
    #[serde(deserialize_with = "super::lenient")]
    dark: Option<DarkAltitude>,
    #[serde(deserialize_with = "super::lenient")]
    translucency: Option<Translucency>,
    #[serde(deserialize_with = "super::lenient")]
    font_scale: Option<FontScale>,
    #[serde(deserialize_with = "super::lenient")]
    font_scale_explicit: Option<bool>,
    #[serde(deserialize_with = "super::lenient")]
    font_family: Option<String>,
    #[serde(deserialize_with = "super::lenient")]
    font_size: Option<u8>,
    #[serde(deserialize_with = "super::lenient")]
    roundness: Option<Roundness>,
    #[serde(deserialize_with = "super::lenient")]
    density: Option<Density>,
    #[serde(deserialize_with = "super::lenient")]
    pixel_companion: Option<PixelCompanion>,
    /// Round two's `system | light | dark | glass` (`translucent` before it).
    mode: Option<Value>,
    /// Round two's surface finish: `luxe | liquid | aurora`.
    material: Option<Value>,
    // Round two's `accent` is dropped: the accent now belongs to the altitude.
}

impl From<StoredAppearance> for Appearance {
    fn from(stored: StoredAppearance) -> Self {
        let mode = stored.mode.as_ref().and_then(Value::as_str);
        let glass = matches!(mode, Some("glass" | "translucent"));
        let legacy_scheme = match mode {
            Some("light") => Scheme::Light,
            Some("dark" | "glass" | "translucent") => Scheme::Dark,
            _ => Scheme::System,
        };
        let legacy_translucency = match stored.material.as_ref().and_then(Value::as_str) {
            Some("luxe") => Some(Translucency::Frosted),
            Some("liquid" | "aurora") => Some(Translucency::Clear),
            _ => glass.then_some(Translucency::Clear),
        };
        let legacy_dark = if glass {
            DarkAltitude::Pleiades
        } else {
            DarkAltitude::default()
        };
        let mut appearance = Self {
            scheme: stored.scheme.unwrap_or(legacy_scheme),
            light: stored.light.unwrap_or_default(),
            dark: stored.dark.unwrap_or(legacy_dark),
            translucency: stored
                .translucency
                .or(legacy_translucency)
                .unwrap_or_default(),
            font_family: stored
                .font_family
                .filter(|name| validate_family(name).is_ok()),
            roundness: stored.roundness.unwrap_or_default(),
            density: stored.density.unwrap_or_default(),
            pixel_companion: stored.pixel_companion.unwrap_or_default(),
            ..Self::default()
        };
        let size = match stored.font_size.filter(|n| validate_points(*n).is_ok()) {
            Some(points) => TextSize::Points(points),
            None => match stored.font_scale {
                Some(FontScale::Default) if stored.font_scale_explicit != Some(true) => {
                    TextSize::System
                }
                Some(scale) => TextSize::Scale(scale),
                None => TextSize::System,
            },
        };
        appearance.set_text_size(size);
        appearance
    }
}

/// Pane opacity when the renderer cannot blur the ground behind it.
const UNBLURRED_PANE_FLOOR: u8 = 0xE6;
/// Floating surfaces (menus, dialogs) stay nearly opaque over any content.
const FLOAT_ALPHA: u8 = 0xF2;
/// How much more opaque a raised card is than the pane it sits on.
const RAISED_ALPHA_STEP: u8 = 0x14;
/// How far a raised surface's colour moves toward white.
const RAISED_LIFT: f32 = 0.06;

impl Translucency {
    /// The pane's alpha byte for this translucency on this renderer.
    #[must_use]
    pub const fn pane_alpha(self, backdrop: Backdrop) -> u8 {
        match (self, backdrop) {
            (Self::Solid, _) => 0xFF,
            (_, Backdrop::Unblurred) => UNBLURRED_PANE_FLOOR,
            (Self::Frosted, Backdrop::Blurred) => 0xC7,
            (Self::Clear, Backdrop::Blurred) => 0x9E,
        }
    }
}

/// An opaque sRGB colour, for deriving tokens from the altitude table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Rgb([u8; 3]);

impl Rgb {
    const WHITE: Self = Self([0xFF; 3]);

    /// Parse a `#RRGGBB` constant from the altitude table.
    fn parse(hex: &str) -> Self {
        let channel = |at: usize| {
            u8::from_str_radix(&hex[at..at + 2], 16).expect("altitude colours are #RRGGBB")
        };
        Self([channel(1), channel(3), channel(5)])
    }

    /// This colour moved `share` (0 to 1) of the way toward `toward`.
    fn mix(self, toward: Self, share: f32) -> Self {
        Self(std::array::from_fn(|index| {
            let from = f32::from(self.0[index]);
            let to = f32::from(toward.0[index]);
            // The result stays between two bytes, so the cast cannot truncate.
            (from + (to - from) * share).round() as u8
        }))
    }

    /// `top` at `alpha` composited over this colour.
    fn under(self, top: Self, alpha: u8) -> Self {
        self.mix(top, f32::from(alpha) / 255.0)
    }

    #[cfg(test)]
    fn channels(self) -> [f64; 3] {
        self.0.map(f64::from)
    }

    fn hex(self) -> String {
        let [red, green, blue] = self.0;
        format!("#{red:02X}{green:02X}{blue:02X}")
    }

    fn with_alpha(self, alpha: u8) -> String {
        format!("{}{alpha:02X}", self.hex())
    }
}

fn veil_alpha(colors: &AltitudeColors, pane_alpha: u8) -> u8 {
    colors.veil.min(pane_alpha)
}

/// NSH default corner radius, in rem. Roundness multiplies it.
const BASE_RADIUS_REM: f32 = 0.625;

/// The NSH `setTheme` payload for `appearance`: a partial theme carrying the
/// light altitude in `light` and the dark altitude in `dark`, so following
/// the system scheme needs no second call. The scheme itself is applied
/// through `setColorScheme`.
#[must_use]
pub fn theme_tokens(appearance: &Appearance, backdrop: Backdrop) -> Value {
    let radius = BASE_RADIUS_REM * appearance.roundness.factor();
    let translucency = appearance.translucency;
    let mut theme = json!({"radius":format!("{radius}rem")});
    if let Some(family) = &appearance.font_family {
        theme["font-sans"] = json!(family);
    }
    let mut desktop = json!({});
    if appearance.light == LightAltitude::CloudLine {
        let light = AltitudeColors {
            stops: ["#ECF3FA", "#F0F4FB", "#F2F4FC", "#F4F1F8"],
            veil: 0,
            primary: "#5066BF",
            ..*appearance.light.colors()
        };
        desktop["light"] = scheme_tokens(&light, false, translucency, backdrop);
    }
    if appearance.dark == DarkAltitude::Andromeda {
        let dark = AltitudeColors {
            stops: ["#1D2230", "#1E212D", "#20212A", "#212027"],
            veil: 0,
            pane: "#191B20",
            primary: "#9CB0FF",
            muted_foreground: "#969BAB",
            ..*appearance.dark.colors()
        };
        desktop["dark"] = scheme_tokens(&dark, true, translucency, backdrop);
    }
    json!({
        "desktop": desktop,
        "cssVars": {
            "theme": theme,
            "light": scheme_tokens(appearance.light.colors(), false, translucency, backdrop),
            "dark": scheme_tokens(appearance.dark.colors(), true, translucency, backdrop),
        }
    })
}

fn scheme_tokens(
    colors: &AltitudeColors,
    dark: bool,
    translucency: Translucency,
    backdrop: Backdrop,
) -> Value {
    let stops = colors.stops.map(Rgb::parse);
    let pane = Rgb::parse(colors.pane);
    let foreground = Rgb::parse(colors.foreground);
    let primary = Rgb::parse(colors.primary);
    let pane_alpha = translucency.pane_alpha(backdrop);
    let raised = pane.mix(Rgb::WHITE, RAISED_LIFT);
    let raised_alpha = pane_alpha.saturating_add(RAISED_ALPHA_STEP);
    let float_alpha = if translucency == Translucency::Solid {
        0xFF
    } else {
        FLOAT_ALPHA
    };
    // Opaque stand-ins for the title bar and older opaque surfaces: the pane
    // as it shows over the top of the ground (sidebar) and its middle.
    let sidebar = stops[0].under(pane, pane_alpha);
    let background = stops[1].under(pane, pane_alpha);
    let border_alpha = 0x1F;

    let mut tokens = Map::new();
    let mut set = |name: &str, value: String| {
        tokens.insert(name.to_owned(), Value::from(value));
    };
    // The ground as shown: each altitude stop under the veil, so text laid
    // straight on it (the sidebar) is legible by construction.
    let veil = veil_alpha(colors, pane_alpha);
    for (index, stop) in stops.iter().enumerate() {
        set(
            &format!("ground-{}", index + 1),
            stop.under(pane, veil).hex(),
        );
    }
    set("pane", pane.with_alpha(pane_alpha));
    set("pane-raised", raised.with_alpha(raised_alpha));
    set("float", raised.with_alpha(float_alpha));
    set(
        "edge",
        Rgb::WHITE.with_alpha(if dark { 0x24 } else { 0x99 }),
    );
    set(
        "shade",
        (if dark { "#00000040" } else { "#1B1F3B1F" }).to_owned(),
    );

    set("background", background.hex());
    set("sidebar", sidebar.hex());
    set(
        "sidebar-border",
        sidebar.under(foreground, border_alpha).hex(),
    );
    set("card", raised.with_alpha(raised_alpha));
    set("popover", raised.with_alpha(float_alpha));
    for name in ["muted", "accent"] {
        set(name, foreground.with_alpha(0x14));
    }
    for name in ["border", "input"] {
        set(name, foreground.with_alpha(border_alpha));
    }
    for name in [
        "foreground",
        "sidebar-foreground",
        "card-foreground",
        "popover-foreground",
        "accent-foreground",
        "sidebar-accent-foreground",
    ] {
        set(name, colors.foreground.to_owned());
    }
    set("muted-foreground", colors.muted_foreground.to_owned());
    for name in ["primary", "sidebar-primary", "ring", "chart-1"] {
        set(name, colors.primary.to_owned());
    }
    for name in ["primary-foreground", "sidebar-primary-foreground"] {
        set(name, colors.on_primary.to_owned());
    }
    set("sidebar-accent", primary.with_alpha(0x2E));

    for (role, light, dark_color) in [
        (SemanticColor::Dim, "#526070", "#a7b0bd"),
        (SemanticColor::ToolPending, "#526070", "#a7b0bd"),
        (SemanticColor::ToolOk, "#186347", "#86d5ae"),
        (SemanticColor::ToolErr, "#a72538", "#ff9da5"),
        (SemanticColor::DiffAdd, "#17593c", "#9ce1b6"),
        (SemanticColor::DiffDel, "#912638", "#ffb0b7"),
        (SemanticColor::DiffCtx, "#324154", "#d0d9e5"),
        (SemanticColor::DiffGutter, "#526070", "#a7b0bd"),
    ] {
        set(
            &role.css_var()[2..],
            (if dark { dark_color } else { light }).to_owned(),
        );
    }
    set(
        &SemanticColor::ToolRunning.css_var()[2..],
        colors.primary.to_owned(),
    );
    for (role, light, dark_color) in [
        (SemanticColor::DiffAdd, "#e8f5ed", "#163429"),
        (SemanticColor::DiffDel, "#faeaec", "#3b222a"),
    ] {
        set(
            &format!("{}-bg", &role.css_var()[2..]),
            (if dark { dark_color } else { light }).to_owned(),
        );
    }
    Value::Object(tokens)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// WCAG relative luminance of sRGB channels 0..=255.
    fn luminance(channels: [f64; 3]) -> f64 {
        let linear = |value: f64| {
            let value = value / 255.0;
            if value <= 0.040_45 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(channels[0]) + 0.7152 * linear(channels[1]) + 0.0722 * linear(channels[2])
    }

    /// WCAG contrast ratio between two opaque colours.
    fn contrast(first: [f64; 3], second: [f64; 3]) -> f64 {
        let (first, second) = (luminance(first), luminance(second));
        (first.max(second) + 0.05) / (first.min(second) + 0.05)
    }

    /// Text needs 4.5 : 1, secondary text too: captions are 11 px, not large
    /// text. The accent marks controls and icons, which need 3 : 1.
    const TEXT_CONTRAST: f64 = 4.5;
    const ACCENT_CONTRAST: f64 = 3.0;
    /// Headroom above the lowest legible veil, for rounding in the renderer.
    const VEIL_MARGIN: u8 = 0x0C;

    /// The alpha of the veil over the ground: the lightest wash of the pane colour
    /// that keeps every text role legible over every altitude stop, so vivid
    /// altitudes get more veil and deep ones show their gradient nearly bare.
    /// Never more opaque than the pane, so the floating main pane stays in front.
    fn reference_veil_alpha(colors: &AltitudeColors, pane_alpha: u8) -> u8 {
        let pane = Rgb::parse(colors.pane);
        let roles = [
            (Rgb::parse(colors.foreground), TEXT_CONTRAST),
            (Rgb::parse(colors.muted_foreground), TEXT_CONTRAST),
            (Rgb::parse(colors.primary), ACCENT_CONTRAST),
        ];
        let legible = |alpha: u8| {
            colors.stops.iter().all(|stop| {
                let shown = Rgb::parse(stop).under(pane, alpha).channels();
                roles
                    .iter()
                    .all(|(text, minimum)| contrast(text.channels(), shown) >= *minimum)
            })
        };
        let lowest = (0..=pane_alpha)
            .find(|&alpha| legible(alpha))
            .unwrap_or(pane_alpha);
        lowest.saturating_add(VEIL_MARGIN).min(pane_alpha)
    }

    const TRANSLUCENCIES: [Translucency; 3] = [
        Translucency::Solid,
        Translucency::Frosted,
        Translucency::Clear,
    ];
    const BACKDROPS: [Backdrop; 2] = [Backdrop::Blurred, Backdrop::Unblurred];

    /// Every altitude with the scheme it fills and the tokens it produces.
    fn every_altitude(
        translucency: Translucency,
        backdrop: Backdrop,
    ) -> Vec<(&'static str, &'static AltitudeColors, Value)> {
        let mut out = Vec::new();
        for light in LightAltitude::ALL {
            let appearance = Appearance {
                light,
                translucency,
                ..Appearance::default()
            };
            let tokens = theme_tokens(&appearance, backdrop)["cssVars"]["light"].clone();
            out.push(("light", light.colors(), tokens));
        }
        for dark in DarkAltitude::ALL {
            let appearance = Appearance {
                dark,
                translucency,
                ..Appearance::default()
            };
            let tokens = theme_tokens(&appearance, backdrop)["cssVars"]["dark"].clone();
            out.push(("dark", dark.colors(), tokens));
        }
        out
    }

    /// `#RRGGBB` or `#RRGGBBAA` as channels 0..=255 and alpha 0..=1.
    fn parse(color: &str) -> ([f64; 3], f64) {
        let byte = |at: usize| f64::from(u8::from_str_radix(&color[at..at + 2], 16).unwrap());
        let alpha = if color.len() == 9 {
            byte(7) / 255.0
        } else {
            1.0
        };
        ([byte(1), byte(3), byte(5)], alpha)
    }

    fn over(top: &str, bottom: [f64; 3]) -> [f64; 3] {
        let (channels, alpha) = parse(top);
        std::array::from_fn(|index| channels[index] * alpha + bottom[index] * (1.0 - alpha))
    }

    /// Report the contrast of each text role over every surface and stop.
    fn worst_ratios(tokens: &Value, mut report: impl FnMut(&str, &str, &str, f64)) {
        for surface in ["ground", "pane", "pane-raised", "float"] {
            for index in 1..=4 {
                let stop = tokens[format!("ground-{index}")].as_str().unwrap();
                let shown = match surface {
                    "ground" => parse(stop).0,
                    _ => over(tokens[surface].as_str().unwrap(), parse(stop).0),
                };
                for role in ["foreground", "muted-foreground", "primary"] {
                    let ratio = contrast(parse(tokens[role].as_str().unwrap()).0, shown);
                    report(surface, stop, role, ratio);
                }
            }
        }
    }

    #[test]
    fn desktop_defaults_preserve_other_altitudes_and_pane_opacity() {
        for translucency in TRANSLUCENCIES {
            for backdrop in BACKDROPS {
                let mut appearance = Appearance {
                    translucency,
                    ..Appearance::default()
                };
                let theme = theme_tokens(&appearance, backdrop);
                let desktop = &theme["desktop"];
                assert_eq!(desktop["light"]["ground-1"], "#ECF3FA");
                assert_eq!(desktop["light"]["ground-4"], "#F4F1F8");
                assert_eq!(desktop["light"]["primary"], "#5066BF");
                assert_eq!(desktop["dark"]["ground-1"], "#1D2230");
                assert_eq!(desktop["dark"]["ground-4"], "#212027");
                assert_eq!(desktop["dark"]["primary"], "#9CB0FF");
                for scheme in ["light", "dark"] {
                    let tokens = &desktop[scheme];
                    assert_eq!(
                        parse(tokens["pane"].as_str().unwrap()).1,
                        parse(theme["cssVars"][scheme]["pane"].as_str().unwrap()).1
                    );
                    worst_ratios(tokens, |surface, stop, role, ratio| {
                        let min = if role == "primary" {
                            ACCENT_CONTRAST
                        } else {
                            TEXT_CONTRAST
                        };
                        assert!(
                            ratio >= min,
                            "{scheme} {surface} over {stop}: {role} {ratio:.2}:1"
                        );
                    });
                }
                appearance.light = LightAltitude::Sunrise;
                let custom = theme_tokens(&appearance, backdrop);
                assert!(custom["desktop"].get("light").is_none());
                assert_eq!(custom["desktop"]["dark"], desktop["dark"]);
                appearance.dark = DarkAltitude::LowOrbit;
                assert!(theme_tokens(&appearance, backdrop)["desktop"]
                    .get("dark")
                    .is_none());
            }
        }
    }

    #[test]
    fn altitude_stops_match_the_reference_table() {
        assert_eq!(
            LightAltitude::CloudLine.colors().stops,
            ["#B7E3FB", "#ABE0FD", "#B7CAFA", "#E4C3EA"]
        );
        assert_eq!(DarkAltitude::EdgeOfLight.colors().stops[3], "#000B29");
        assert_eq!(DarkAltitude::Stratosphere.colors().stops[0], "#6F96F0");
        assert_eq!(LightAltitude::ALL.len(), 3);
        assert_eq!(DarkAltitude::ALL.len(), 7);
    }

    #[test]
    fn surfaces_reach_contrast_for_every_altitude_translucency_and_backdrop() {
        let mut failures = Vec::new();
        for translucency in TRANSLUCENCIES {
            for backdrop in BACKDROPS {
                for (_, colors, tokens) in every_altitude(translucency, backdrop) {
                    worst_ratios(&tokens, |surface, stop, role, ratio| {
                        let minimum = match role {
                            "foreground" | "muted-foreground" => TEXT_CONTRAST,
                            "primary" => ACCENT_CONTRAST,
                            _ => unreachable!(),
                        };
                        if ratio < minimum {
                            failures.push(format!(
                                "{} {translucency:?} {backdrop:?} {surface} over {stop}: {role} {ratio:.2}:1",
                                colors.name
                            ));
                        }
                    });
                    let on_primary = contrast(
                        parse(tokens["primary-foreground"].as_str().unwrap()).0,
                        parse(tokens["primary"].as_str().unwrap()).0,
                    );
                    if on_primary < TEXT_CONTRAST {
                        failures.push(format!(
                            "{} primary-foreground {on_primary:.2}:1",
                            colors.name
                        ));
                    }
                }
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn palette_veils_match_the_contrast_search() {
        let mut failures = Vec::new();
        for colors in LightAltitude::ALL
            .map(LightAltitude::colors)
            .into_iter()
            .chain(DarkAltitude::ALL.map(DarkAltitude::colors))
        {
            let required = reference_veil_alpha(colors, u8::MAX);
            if colors.veil != required {
                failures.push((colors.name, required));
            }
        }
        assert!(failures.is_empty(), "{failures:?}");
    }

    #[test]
    fn the_veil_stays_under_the_pane_and_thins_on_deep_altitudes() {
        let altitudes = LightAltitude::ALL
            .iter()
            .map(|altitude| altitude.colors())
            .chain(DarkAltitude::ALL.iter().map(|altitude| altitude.colors()));
        for colors in altitudes {
            for translucency in TRANSLUCENCIES {
                for backdrop in BACKDROPS {
                    let pane = translucency.pane_alpha(backdrop);
                    assert_eq!(
                        veil_alpha(colors, pane),
                        reference_veil_alpha(colors, pane),
                        "{}",
                        colors.name
                    );
                    assert!(veil_alpha(colors, pane) <= pane, "{}", colors.name);
                }
            }
        }
        let frosted = Translucency::Frosted.pane_alpha(Backdrop::Blurred);
        assert!(
            veil_alpha(DarkAltitude::Andromeda.colors(), frosted)
                < veil_alpha(DarkAltitude::Stratosphere.colors(), frosted)
        );
    }

    /// `cargo test -p shared-ui-logic contrast_report -- --ignored --nocapture`
    #[test]
    #[ignore = "prints the per-altitude minimum ratios for the run document"]
    fn contrast_report() {
        println!("| Altitude | Foreground | Secondary | Accent | Veil (Frosted) |");
        println!("|---|---:|---:|---:|---:|");
        for (_, colors, _) in every_altitude(Translucency::Solid, Backdrop::Blurred) {
            let mut lowest = [f64::MAX; 3];
            for translucency in TRANSLUCENCIES {
                for backdrop in BACKDROPS {
                    let tokens = every_altitude(translucency, backdrop)
                        .into_iter()
                        .find(|(_, other, _)| other.name == colors.name)
                        .unwrap()
                        .2;
                    worst_ratios(&tokens, |_, _, role, ratio| {
                        let slot = match role {
                            "foreground" => 0,
                            "muted-foreground" => 1,
                            _ => 2,
                        };
                        lowest[slot] = lowest[slot].min(ratio);
                    });
                }
            }
            let frosted = Translucency::Frosted.pane_alpha(Backdrop::Blurred);
            let veil = f64::from(veil_alpha(colors, frosted)) / 255.0;
            println!(
                "| {} | {:.2} | {:.2} | {:.2} | {:.0} % |",
                colors.name,
                lowest[0],
                lowest[1],
                lowest[2],
                veil * 100.0
            );
        }
    }

    #[test]
    fn light_altitude_fills_light_and_dark_altitude_fills_dark() {
        let appearance = Appearance {
            light: LightAltitude::Sunrise,
            dark: DarkAltitude::EdgeOfLight,
            ..Appearance::default()
        };
        let vars = &theme_tokens(&appearance, Backdrop::Blurred)["cssVars"];
        // The ground is the altitude's own stop under its veil.
        let shown = |colors: &AltitudeColors, stop: &str| {
            let pane = Translucency::Frosted.pane_alpha(Backdrop::Blurred);
            Rgb::parse(stop)
                .under(Rgb::parse(colors.pane), veil_alpha(colors, pane))
                .hex()
        };
        let (sunrise, edge) = (
            LightAltitude::Sunrise.colors(),
            DarkAltitude::EdgeOfLight.colors(),
        );
        assert_eq!(vars["light"]["ground-1"], shown(sunrise, "#FEE2CE"));
        assert_eq!(vars["dark"]["ground-4"], shown(edge, "#000B29"));
        assert_eq!(vars["light"]["primary"], "#AF5570");
        assert_eq!(vars["dark"]["primary"], "#5E7FC9");
    }

    #[test]
    fn custom_family_overrides_only_sans() {
        let mut a = Appearance {
            font_family: Some("Noto Sans CJK SC".into()),
            ..Default::default()
        };
        let tokens = theme_tokens(&a, Backdrop::Blurred);
        assert_eq!(tokens["cssVars"]["theme"]["font-sans"], "Noto Sans CJK SC");
        assert!(tokens["cssVars"]["theme"].get("font-mono").is_none());
        a.font_family = None;
        assert!(theme_tokens(&a, Backdrop::Blurred)["cssVars"]["theme"]
            .get("font-sans")
            .is_none());
    }

    #[test]
    fn standard_tokens_stay_opaque_hex() {
        let opaque = |value: &Value| {
            let text = value.as_str().unwrap_or_default();
            text.len() == 7
                && text.starts_with('#')
                && text[1..].chars().all(|c| c.is_ascii_hexdigit())
        };
        for translucency in TRANSLUCENCIES {
            for backdrop in BACKDROPS {
                for (scheme, colors, tokens) in every_altitude(translucency, backdrop) {
                    for name in ["background", "sidebar", "sidebar-border"] {
                        assert!(
                            opaque(&tokens[name]),
                            "{} {scheme} {name}: {}",
                            colors.name,
                            tokens[name]
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn unblurred_backdrop_raises_the_pane_floor() {
        let clear = Translucency::Clear;
        assert!(clear.pane_alpha(Backdrop::Unblurred) >= 0xE6);
        assert!(clear.pane_alpha(Backdrop::Unblurred) > clear.pane_alpha(Backdrop::Blurred));
        assert!(
            Translucency::Frosted.pane_alpha(Backdrop::Blurred)
                > clear.pane_alpha(Backdrop::Blurred)
        );
    }

    #[test]
    fn solid_panes_are_opaque() {
        for backdrop in BACKDROPS {
            for (_, colors, tokens) in every_altitude(Translucency::Solid, backdrop) {
                for surface in ["pane", "pane-raised", "float"] {
                    assert!(
                        tokens[surface].as_str().unwrap().ends_with("FF"),
                        "{} {surface}",
                        colors.name
                    );
                }
            }
        }
    }

    #[test]
    fn storage_values_roundtrip_for_all() {
        for value in FontScale::ALL {
            assert_eq!(FontScale::from_storage(Some(value.css_value())), value);
        }
        for value in Roundness::ALL {
            assert_eq!(Roundness::from_storage(Some(value.css_value())), value);
        }
        for value in Density::ALL {
            assert_eq!(Density::from_storage(Some(value.css_value())), value);
        }
        assert_eq!(Density::from_storage(Some("garbage")), Density::Compact);
        assert_eq!(FontScale::from_storage(None), FontScale::Default);
    }

    #[test]
    fn factors_match_css_values() {
        for value in FontScale::ALL {
            assert_eq!(value.css_value().parse::<f32>().ok(), Some(value.factor()));
        }
        for value in Roundness::ALL {
            assert_eq!(value.css_value().parse::<f32>().ok(), Some(value.factor()));
        }
    }

    #[test]
    fn roundness_scales_the_radius() {
        for (roundness, radius) in [
            (Roundness::Sharp, "0rem"),
            (Roundness::Default, "0.625rem"),
            (Roundness::Extra, "1.25rem"),
        ] {
            let appearance = Appearance {
                roundness,
                ..Appearance::default()
            };
            assert_eq!(
                theme_tokens(&appearance, Backdrop::Blurred)["cssVars"]["theme"]["radius"],
                radius
            );
        }
    }

    #[test]
    fn appearance_serializes_with_camel_case_axes() {
        let value = serde_json::to_value(Appearance::default()).unwrap();
        assert_eq!(
            value,
            json!({"scheme":"system","light":"cloudLine","dark":"andromeda","translucency":"frosted","fontScale":"default","roundness":"default","density":"compact","pixelCompanion":"on"})
        );
        let back: Appearance = serde_json::from_value(value).unwrap();
        assert_eq!(back, Appearance::default());
    }
}
