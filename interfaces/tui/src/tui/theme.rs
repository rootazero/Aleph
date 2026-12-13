//! Theme loading and semantic terminal colours.
//!
//! Built-in and community themes use the same versioned JSON loader. Community
//! files may extend one built-in theme and override semantic roles and chrome;
//! they contain no executable code and are bounded to 128 KiB.

use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use ratatui::style::Color;
pub use shared_ui_logic::prefs::tui_theme::Preset;
use shared_ui_logic::prefs::tui_theme::{
    builtin_data, parse_palette, validate_name, ChromeData, ColorSpec, PaletteData, BUILTIN_NAMES,
    LEGACY_NAMES, MAX_THEME_BYTES,
};
use shared_ui_logic::transcript::{SemanticColor, ALL_SEMANTIC_COLORS};

pub use shared_ui_logic::transcript::SPINNER_FRAMES;

#[must_use]
pub fn spinner_at(tick: usize) -> char {
    SPINNER_FRAMES
        .get(tick % SPINNER_FRAMES.len().max(1))
        .copied()
        .unwrap_or('⠋')
}

fn read_bounded(path: &Path) -> Result<String, String> {
    let size = fs::metadata(path)
        .map_err(|error| format!("cannot read theme file: {error}"))?
        .len();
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
pub fn load_named(root: &Path, name: &str, truecolor: bool) -> Result<Palette, String> {
    validate_name(name)?;
    if let Some(preset) = Preset::parse(name) {
        if preset == Preset::Terminal {
            return Ok(Palette::for_preset(Preset::Terminal, truecolor));
        }
        if let Some(builtin) = preset.builtin_name() {
            let data = builtin_data(builtin)?;
            return Ok(Palette::from_data(data, preset, truecolor));
        }
    }
    if LEGACY_NAMES.contains(&name) || BUILTIN_NAMES.contains(&name) {
        return Err(format!("reserved built-in theme name {name:?}"));
    }
    let path = root.join("themes").join(format!("{name}.json"));
    let text = read_bounded(&path)?;
    let data = parse_palette(name, &text)?;
    Ok(Palette::from_data(data, Preset::Custom, truecolor))
}

#[derive(Debug, Clone)]
pub struct Palette {
    pub preset: Preset,
    pub truecolor: bool,
    data: Arc<PaletteData>,
}

impl Palette {
    #[must_use]
    pub fn for_preset(preset: Preset, truecolor: bool) -> Self {
        if preset == Preset::Terminal {
            return Self {
                preset,
                truecolor,
                data: Arc::new(terminal_data()),
            };
        }
        let name = preset.builtin_name().unwrap_or("amber");
        let data = builtin_data(name).unwrap_or_else(|_| terminal_data());
        Self::from_data(data, preset, truecolor)
    }

    #[must_use]
    pub fn detect(preset: Preset) -> Self {
        Self::for_preset(preset, supports_truecolor())
    }

    fn from_data(data: PaletteData, preset: Preset, truecolor: bool) -> Self {
        Self {
            preset,
            truecolor,
            data: Arc::new(data),
        }
    }

    #[must_use]
    pub fn name(&self) -> &str {
        &self.data.name
    }

    #[must_use]
    pub fn is_rgb(&self) -> bool {
        self.truecolor && self.preset != Preset::Terminal
    }

    #[must_use]
    pub fn is_light(&self) -> bool {
        self.data.light
    }

    #[must_use]
    pub fn rgb(&self, role: SemanticColor) -> Option<(u8, u8, u8)> {
        self.is_rgb().then(|| self.data.role(role).rgb()).flatten()
    }

    #[must_use]
    pub fn color(&self, role: SemanticColor) -> Color {
        if self.preset == Preset::Terminal {
            return Color::Reset;
        }
        paint(self.data.role(role), self.is_rgb())
    }

    /// A fixed brand colour (the hero logo), downsampled exactly like palette
    /// roles. The `terminal` preset defers to the user's own ANSI palette via
    /// `fallback`, so the logo never overrides a deliberately colourless theme
    /// with hard-coded RGB.
    #[must_use]
    pub fn brand(&self, rgb: (u8, u8, u8), fallback: Color) -> Color {
        if self.preset == Preset::Terminal {
            return fallback;
        }
        paint(&ColorSpec::Rgb(rgb.0, rgb.1, rgb.2), self.is_rgb())
    }

    /// A "translucent" neutral grey for hint text: the grey level of `role`
    /// mixed halfway into the chrome background. Terminals have no alpha, so
    /// this is the alpha blend done ahead of time. `None` when either side is
    /// not a known RGB (terminal preset / 256-colour fallback) — callers then
    /// fall back to the `DIM` attribute.
    #[must_use]
    pub fn faint(&self, role: SemanticColor) -> Option<Color> {
        let (r, g, b) = self.rgb(role)?;
        // An unknown (terminal) background is assumed near-black or
        // paper-white by the theme's light flag; the real one is never
        // painted, so this only has to land on the right side of grey.
        let (br, bg, bb) = self
            .data
            .chrome
            .background
            .rgb()
            .unwrap_or(if self.data.light {
                (243, 240, 232)
            } else {
                (16, 16, 16)
            });
        let grey = ((u16::from(r) + u16::from(g) + u16::from(b)) / 3) as u8;
        let mix = |c: u8| ((u16::from(grey) * 45 + u16::from(c) * 55) / 100) as u8;
        Some(Color::Rgb(mix(br), mix(bg), mix(bb)))
    }

    fn chrome(&self, which: ChromeField) -> Color {
        if self.preset == Preset::Terminal {
            return Color::Reset;
        }
        let spec = match which {
            // The screen background is always the terminal's own default, for
            // every theme: only default-background cells get the terminal's
            // configured opacity / acrylic / blur (Windows Terminal, macOS
            // Terminal/iTerm2, Linux emulators alike) — like font face and
            // size, it is the terminal's setting, not ours. The theme's
            // declared background survives as the blend reference for
            // `faint` and the light/dark decision.
            ChromeField::Background => return Color::Reset,
            ChromeField::Surface => &self.data.chrome.surface,
            ChromeField::Selection => &self.data.chrome.selection_bg,
            ChromeField::User => &self.data.chrome.user_bg,
            ChromeField::Border => &self.data.chrome.border,
            ChromeField::BorderFocused => &self.data.chrome.border_focused,
        };
        paint(spec, self.is_rgb())
    }
}

fn paint(spec: &ColorSpec, rgb: bool) -> Color {
    match spec {
        ColorSpec::Rgb(r, g, b) if rgb => Color::Rgb(*r, *g, *b),
        ColorSpec::Rgb(r, g, b) => Color::Indexed(rgb_to_index(*r, *g, *b)),
        ColorSpec::Indexed(index) => Color::Indexed(*index),
        ColorSpec::Terminal => Color::Reset,
    }
}

fn rgb_to_index(r: u8, g: u8, b: u8) -> u8 {
    let r = u16::from(r) * 5 / 255;
    let g = u16::from(g) * 5 / 255;
    let b = u16::from(b) * 5 / 255;
    (16 + 36 * r + 6 * g + b) as u8
}

fn terminal_data() -> PaletteData {
    PaletteData {
        name: "terminal".to_owned(),
        colors: vec![ColorSpec::Terminal; ALL_SEMANTIC_COLORS.len()],
        chrome: ChromeData {
            background: ColorSpec::Terminal,
            surface: ColorSpec::Terminal,
            selection_bg: ColorSpec::Terminal,
            user_bg: ColorSpec::Terminal,
            border: ColorSpec::Terminal,
            border_focused: ColorSpec::Terminal,
        },
        light: false,
    }
}

/// Terminal chrome and semantic fields flattened for widget consumers.
#[derive(Debug, Clone, Copy)]
pub struct Theme {
    pub user: Color,
    pub assistant: Color,
    pub system: Color,
    pub tool_running: Color,
    pub tool_success: Color,
    pub tool_failed: Color,
    pub tool_name: Color,
    pub heading: Color,
    pub primary: Color,
    pub muted: Color,
    pub reasoning: Color,
    pub error: Color,
    pub warning: Color,
    pub background: Color,
    pub surface: Color,
    pub selection_bg: Color,
    pub user_bg: Color,
    pub border: Color,
    pub border_focused: Color,
    pub status_bg: Color,
    pub status_fg: Color,
    pub connected: Color,
    pub disconnected: Color,
}

#[derive(Clone, Copy)]
enum ChromeField {
    Background,
    Surface,
    Selection,
    User,
    Border,
    BorderFocused,
}

impl Theme {
    #[must_use]
    pub fn from_palette(palette: Palette) -> Self {
        let c = |role| palette.color(role);
        Self {
            user: c(SemanticColor::UserBar),
            assistant: c(SemanticColor::Fg),
            system: c(SemanticColor::AdmonitionNote),
            tool_running: c(SemanticColor::ToolRunning),
            tool_success: c(SemanticColor::ToolOk),
            tool_failed: c(SemanticColor::ToolErr),
            tool_name: c(SemanticColor::Accent),
            heading: c(SemanticColor::Accent),
            primary: c(SemanticColor::Fg),
            muted: c(SemanticColor::Dim),
            reasoning: c(SemanticColor::Dim),
            error: c(SemanticColor::ToolErr),
            warning: c(SemanticColor::AdmonitionWarning),
            background: palette.chrome(ChromeField::Background),
            surface: palette.chrome(ChromeField::Surface),
            selection_bg: palette.chrome(ChromeField::Selection),
            user_bg: palette.chrome(ChromeField::User),
            border: palette.chrome(ChromeField::Border),
            border_focused: palette.chrome(ChromeField::BorderFocused),
            status_bg: palette.chrome(ChromeField::Background),
            status_fg: c(SemanticColor::Dim),
            connected: c(SemanticColor::ToolOk),
            disconnected: c(SemanticColor::ToolErr),
        }
    }
}

fn env_value(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

/// Pure capability selection for tests and callers with explicit environment values.
#[must_use]
pub fn detect_truecolor(
    color_override: Option<&str>,
    colorterm: Option<&str>,
    wt_session: Option<&str>,
    term: Option<&str>,
) -> bool {
    match color_override.map(str::to_ascii_lowercase).as_deref() {
        Some("truecolor") => return true,
        Some("ansi" | "256") => return false,
        _ => {}
    }
    if colorterm.is_some_and(|value| {
        let value = value.to_ascii_lowercase();
        value.contains("truecolor") || value.contains("24bit")
    }) || wt_session.is_some_and(|value| !value.is_empty())
    {
        return true;
    }
    term.is_some_and(|value| {
        let value = value.to_ascii_lowercase();
        value.ends_with("-direct")
            || matches!(
                value.as_str(),
                "xterm-kitty" | "alacritty" | "wezterm" | "foot"
            )
    })
}

#[must_use]
pub fn supports_truecolor() -> bool {
    detect_truecolor(
        env_value("ALEPH_TUI_COLOR").as_deref(),
        env_value("COLORTERM").as_deref(),
        env_value("WT_SESSION").as_deref(),
        env_value("TERM").as_deref(),
    )
}

#[cfg(not(test))]
fn aleph_home() -> Option<PathBuf> {
    aleph_protocol::paths::aleph_home()
}

#[must_use]
pub fn theme_file() -> Option<PathBuf> {
    #[cfg(test)]
    {
        None
    }
    #[cfg(not(test))]
    {
        aleph_home().map(|home| home.join("tui-theme"))
    }
}

fn theme_root() -> Option<PathBuf> {
    #[cfg(test)]
    {
        None
    }
    #[cfg(not(test))]
    {
        aleph_home()
    }
}

#[derive(Debug)]
struct BootState {
    palette: Palette,
    warnings: Vec<String>,
}

fn boot_at(root: &Path, env: Option<&str>, stored: Option<&str>, truecolor: bool) -> BootState {
    let mut warnings = Vec::new();
    for (source, candidate) in [("ALEPH_TUI_THEME", env), ("stored preference", stored)] {
        let Some(candidate) = candidate.map(str::trim).filter(|value| !value.is_empty()) else {
            continue;
        };
        match load_named(root, candidate, truecolor) {
            Ok(palette) => return BootState { palette, warnings },
            Err(error) => warnings.push(format!("{source} {candidate:?} ignored: {error}")),
        }
    }
    let palette = load_named(root, "amber", truecolor)
        .unwrap_or_else(|_| Palette::for_preset(Preset::Amber, truecolor));
    BootState { palette, warnings }
}

#[derive(Debug)]
struct SessionTheme {
    palette: Palette,
    warnings: Vec<String>,
}

impl SessionTheme {
    fn new(palette: Palette) -> Self {
        Self {
            palette,
            warnings: Vec::new(),
        }
    }

    fn select(&mut self, root: &Path, name: &str, truecolor: bool) -> Result<(), String> {
        let loaded = load_named(root, name, truecolor)?;
        self.palette = loaded;
        Ok(())
    }
}

static CURRENT: OnceLock<Mutex<SessionTheme>> = OnceLock::new();

fn current() -> &'static Mutex<SessionTheme> {
    CURRENT.get_or_init(|| {
        #[cfg(test)]
        let state = SessionTheme::new(Palette::for_preset(Preset::Amber, false));
        #[cfg(not(test))]
        let state = {
            let root = theme_root().unwrap_or_default();
            let mut read_warnings = Vec::new();
            let stored = theme_file().and_then(|path| match read_bounded(&path) {
                Ok(text) => Some(text),
                Err(_) if !path.exists() => None,
                Err(error) => {
                    read_warnings.push(format!("stored preference ignored: {error}"));
                    None
                }
            });
            let boot = boot_at(
                &root,
                env_value("ALEPH_TUI_THEME").as_deref(),
                stored.as_deref(),
                supports_truecolor(),
            );
            let mut state = SessionTheme::new(boot.palette);
            state.warnings = read_warnings;
            state.warnings.extend(boot.warnings);
            state
        };
        Mutex::new(state)
    })
}

/// Initialize the lazy process-wide TUI theme.
pub fn initialize() {
    let _ = current();
}

#[cfg(test)]
thread_local! {
    static TEST_PALETTE: std::cell::RefCell<Option<Palette>> = const { std::cell::RefCell::new(None) };
}

/// Scope renderer tests to a thread-local palette, restoring it even on panic.
#[cfg(test)]
pub(crate) fn with_test_palette<T>(palette: Palette, run: impl FnOnce() -> T) -> T {
    struct Restore(Option<Palette>);
    impl Drop for Restore {
        fn drop(&mut self) {
            TEST_PALETTE.with(|slot| {
                slot.replace(self.0.take());
            });
        }
    }
    let _restore = Restore(TEST_PALETTE.with(|slot| slot.replace(Some(palette))));
    run()
}

#[must_use]
pub fn palette() -> Palette {
    #[cfg(test)]
    if let Some(palette) = TEST_PALETTE.with(|slot| slot.borrow().clone()) {
        return palette;
    }
    current()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .palette
        .clone()
}

#[must_use]
pub fn theme() -> Theme {
    Theme::from_palette(palette())
}

#[must_use]
pub fn current_preset() -> Preset {
    palette().preset
}

#[must_use]
pub fn current_theme_name() -> String {
    palette().name().to_owned()
}

/// Validate and install a theme atomically. The active theme is untouched on error.
pub fn select_theme(name: &str) -> Result<(), String> {
    let root = theme_root().unwrap_or_else(|| PathBuf::from("."));
    current()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .select(&root, name, supports_truecolor())
}

fn remember_theme_at(root: &Path, name: &str, truecolor: bool) -> io::Result<PathBuf> {
    load_named(root, name, truecolor)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
    let path = root.join("tui-theme");
    fs::create_dir_all(root)
        .and_then(|_| fs::write(&path, name))
        .map(|_| path)
}

pub fn remember_theme(name: &str) -> io::Result<PathBuf> {
    let root = theme_root()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no Aleph home directory"))?;
    remember_theme_at(&root, name, supports_truecolor())
}

/// Return valid built-in and community names, plus diagnostics for skipped files.
#[must_use]
pub fn available_themes() -> (Vec<String>, Vec<String>) {
    let root = theme_root().unwrap_or_else(|| PathBuf::from("."));
    available_themes_at(&root, supports_truecolor())
}

fn available_themes_at(root: &Path, truecolor: bool) -> (Vec<String>, Vec<String>) {
    let mut names = BUILTIN_NAMES
        .iter()
        .map(|name| (*name).to_owned())
        .collect::<Vec<_>>();
    let mut diagnostics = Vec::new();
    let directory = root.join("themes");
    let Ok(entries) = fs::read_dir(&directory) else {
        return (names, diagnostics);
    };
    let mut community = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let path = entry.path();
            (path.extension().and_then(|value| value.to_str()) == Some("json"))
                .then(|| {
                    path.file_stem()
                        .and_then(|value| value.to_str())
                        .map(str::to_owned)
                })
                .flatten()
        })
        .collect::<Vec<_>>();
    community.sort();
    for name in community {
        if BUILTIN_NAMES.contains(&name.as_str()) || LEGACY_NAMES.contains(&name.as_str()) {
            diagnostics.push(format!(
                "{name:?} skipped: reserved built-in name cannot be overridden"
            ));
            continue;
        }
        match load_named(root, &name, truecolor) {
            Ok(_) => names.push(name),
            Err(error) => diagnostics.push(format!("{name:?} skipped: {error}")),
        }
    }
    (names, diagnostics)
}

#[must_use]
pub fn take_boot_warnings() -> Vec<String> {
    std::mem::take(
        &mut current()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .warnings,
    )
}

// Compatibility with the old preset-only caller surface.
pub fn set_preset(preset: Preset) {
    current()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .palette = Palette::detect(preset);
}

pub fn remember_preset(preset: Preset) -> io::Result<PathBuf> {
    remember_theme(preset.name())
}

#[cfg(test)]
#[path = "theme/tests.rs"]
mod tests;
