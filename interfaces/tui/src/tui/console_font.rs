//! Scoped changes to a verified, directly rendered console. Never edit host profiles.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Font {
    face: String,
    height: i16,
    width: i16,
    family: u32,
    weight: u32,
    index: u32,
}

trait Device: Send {
    fn read(&self) -> Result<Font, String>;
    fn set(&self, font: &Font) -> Result<(), String>;
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum FontOutcome {
    Applied(String),
    Unsupported(&'static str),
    Substituted(String),
    Failed(String),
    Unchanged,
}

#[derive(Debug)]
enum Change {
    Verified(Font),
    Pending(Font),
}

impl Change {
    fn matches(&self, actual: &Font) -> bool {
        match self {
            Self::Verified(font) => font == actual,
            Self::Pending(request) => {
                // Conhost computes the width when the request specifies zero.
                let mut expected = request.clone();
                expected.width = actual.width;
                expected == *actual
            }
        }
    }
}

pub(super) struct ConsoleFont {
    device: Option<Box<dyn Device>>,
    baseline: Option<Font>,
    owned: Option<Change>,
}

impl std::fmt::Debug for ConsoleFont {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConsoleFont")
            .field("owned", &self.owned)
            .finish_non_exhaustive()
    }
}

#[cfg(any(windows, test))]
fn direct_console(tty: bool, visible: bool, class: &str) -> bool {
    tty && visible && class == "ConsoleWindowClass"
}

fn host_hint() -> Option<&'static str> {
    let has = |name| std::env::var_os(name).is_some();
    if has("SSH_CONNECTION") || has("SSH_CLIENT") || has("SSH_TTY") {
        Some("SSH: set the font in the local terminal profile")
    } else if has("TMUX") || has("STY") {
        Some("Set the font in the terminal hosting this multiplexer")
    } else if has("WT_SESSION") {
        Some("Windows Terminal: Settings > Profiles > Appearance > Font")
    } else if has("TERM_PROGRAM") || has("WEZTERM_PANE") || has("ConEmuPID") || has("ANSICON") {
        Some("Set the font in the enclosing terminal's settings")
    } else {
        None
    }
}

fn cell_height(points: u8, dpi: u32) -> i16 {
    let dpi = if dpi == 0 { 96 } else { dpi };
    ((u64::from(points) * u64::from(dpi) + 36) / 72).min(i16::MAX as u64) as i16
}

impl ConsoleFont {
    pub(super) fn available(&self) -> bool {
        self.device.is_some()
    }

    pub(super) fn apply_points(&mut self, family: Option<&str>, points: Option<u8>) -> FontOutcome {
        #[cfg(windows)]
        let dpi = win::Console::dpi();
        #[cfg(not(windows))]
        let dpi = 96;
        self.apply(family, points.map(|n| cell_height(n, dpi)))
    }

    pub(super) fn capture() -> Self {
        #[cfg(windows)]
        if host_hint().is_none() && win::Console::available() {
            return Self::new(win::Console);
        }
        Self {
            device: None,
            baseline: None,
            owned: None,
        }
    }

    #[cfg(any(windows, test))]
    fn new(device: impl Device + 'static) -> Self {
        Self {
            device: Some(Box::new(device)),
            baseline: None,
            owned: None,
        }
    }

    pub(super) fn apply(&mut self, family: Option<&str>, size: Option<i16>) -> FontOutcome {
        if family.is_none() && size.is_none() {
            return self.restore();
        }
        let Some(device) = self.device.as_ref() else {
            return FontOutcome::Unsupported(
                host_hint().unwrap_or("Set the font in your terminal profile"),
            );
        };
        if family
            .is_some_and(|s| s.is_empty() || s.contains('\0') || s.encode_utf16().count() >= 32)
        {
            return FontOutcome::Failed("Console font names must fit in 31 UTF-16 units".into());
        }
        let current = match device.read() {
            Ok(x) => x,
            Err(e) => return FontOutcome::Failed(e),
        };
        if !self
            .owned
            .as_ref()
            .is_some_and(|change| change.matches(&current))
        {
            self.baseline = Some(current.clone());
            self.owned = None;
        }
        let mut next = self.baseline.clone().unwrap_or_else(|| current.clone());
        if let Some(face) = family {
            next.face = face.to_owned();
            next.family = 54; // FF_MODERN, vector and TrueType
            next.weight = 400;
            next.index = 0;
        }
        if let Some(size) = size {
            next.height = size;
        }
        next.width = 0; // Let conhost choose the matching cell width.
        if let Err(e) = device.set(&next) {
            return FontOutcome::Failed(e);
        }
        let actual = match device.read().or_else(|_| device.read()) {
            Ok(x) => x,
            Err(e) => {
                self.owned = Some(Change::Pending(next));
                return FontOutcome::Failed(format!("Font readback failed: {e}"));
            }
        };
        self.owned = Some(Change::Verified(actual.clone()));
        let value = format!("{} {}", actual.face, actual.height);
        if !actual.face.eq_ignore_ascii_case(&next.face) || actual.height != next.height {
            if let FontOutcome::Failed(e) = self.restore() {
                return FontOutcome::Failed(e);
            }
            return FontOutcome::Substituted(value);
        }
        FontOutcome::Applied(value)
    }

    pub(super) fn restore(&mut self) -> FontOutcome {
        let (Some(device), Some(owned), Some(original)) =
            (&self.device, &self.owned, &self.baseline)
        else {
            return FontOutcome::Unchanged;
        };
        match device.read() {
            Err(e) => return FontOutcome::Failed(e),
            Ok(current) if !owned.matches(&current) => {
                self.owned = None;
                return FontOutcome::Unchanged;
            }
            Ok(_) => {}
        }
        if let Err(e) = device.set(original) {
            return FontOutcome::Failed(e);
        }
        match device.read() {
            Ok(current) if current == *original => {
                self.owned = None;
                FontOutcome::Applied(format!("{} {}", current.face, current.height))
            }
            Ok(_) => FontOutcome::Failed("Console did not restore the original font".into()),
            Err(e) => FontOutcome::Failed(e),
        }
    }
}

impl Drop for ConsoleFont {
    fn drop(&mut self) {
        let _ = self.restore();
    }
}
#[cfg(windows)]
mod win {
    use super::*;
    use std::io::{self, IsTerminal};
    use windows_sys::Win32::{
        System::Console::*,
        UI::WindowsAndMessaging::{GetClassNameW, IsWindowVisible},
    };

    pub(super) struct Console;
    impl Console {
        pub(super) fn dpi() -> u32 {
            // SAFETY: the current process borrows its console window handle.
            unsafe { windows_sys::Win32::UI::HiDpi::GetDpiForWindow(GetConsoleWindow()) }
        }

        pub(super) fn available() -> bool {
            let mut class = [0u16; 64];
            // SAFETY: class is a writable buffer and the window is borrowed.
            unsafe {
                let window = GetConsoleWindow();
                if window.is_null() {
                    return false;
                }
                let count = GetClassNameW(window, class.as_mut_ptr(), class.len() as i32);
                direct_console(
                    io::stdin().is_terminal() && io::stdout().is_terminal(),
                    IsWindowVisible(window) != 0,
                    &String::from_utf16_lossy(&class[..count as usize]),
                )
            }
        }
    }
    impl Device for Console {
        fn read(&self) -> Result<Font, String> {
            let mut raw = CONSOLE_FONT_INFOEX {
                cbSize: size_of::<CONSOLE_FONT_INFOEX>() as u32,
                ..Default::default()
            };
            // SAFETY: stdout is borrowed and raw is initialized with its required size.
            if unsafe { GetCurrentConsoleFontEx(GetStdHandle(STD_OUTPUT_HANDLE), 0, &mut raw) } == 0
            {
                return Err(io::Error::last_os_error().to_string());
            }
            let n = raw
                .FaceName
                .iter()
                .position(|c| *c == 0)
                .ok_or("Unterminated font name")?;
            Ok(Font {
                face: String::from_utf16(&raw.FaceName[..n]).map_err(|e| e.to_string())?,
                height: raw.dwFontSize.Y,
                width: raw.dwFontSize.X,
                family: raw.FontFamily,
                weight: raw.FontWeight,
                index: raw.nFont,
            })
        }
        fn set(&self, font: &Font) -> Result<(), String> {
            let mut raw = CONSOLE_FONT_INFOEX {
                cbSize: size_of::<CONSOLE_FONT_INFOEX>() as u32,
                nFont: font.index,
                dwFontSize: COORD {
                    X: font.width,
                    Y: font.height,
                },
                FontFamily: font.family,
                FontWeight: font.weight,
                FaceName: [0; 32],
            };
            for (i, c) in font.face.encode_utf16().enumerate() {
                raw.FaceName[i] = c;
            }
            // SAFETY: both captured and requested names are bounded and NUL-terminated.
            if unsafe { SetCurrentConsoleFontEx(GetStdHandle(STD_OUTPUT_HANDLE), 0, &raw) } == 0 {
                return Err(io::Error::last_os_error().to_string());
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    #[derive(Clone)]
    struct Host(Arc<Mutex<Font>>);
    impl Device for Host {
        fn read(&self) -> Result<Font, String> {
            Ok(self.0.lock().unwrap().clone())
        }
        fn set(&self, font: &Font) -> Result<(), String> {
            let mut next = font.clone();
            if next.face == "Missing" {
                next.face = "Fallback".into()
            }
            *self.0.lock().unwrap() = next;
            Ok(())
        }
    }
    fn host() -> Host {
        Host(Arc::new(Mutex::new(Font {
            face: "Consolas".into(),
            height: 16,
            width: 8,
            family: 54,
            weight: 400,
            index: 0,
        })))
    }
    #[test]
    fn point_sizes_round_to_the_console_dpi() {
        assert_eq!(cell_height(15, 0), 20);
        assert_eq!(cell_height(22, 96), 29);
        assert_eq!(cell_height(12, 144), 24);
    }

    #[test]
    fn regression_explicit_retry_applies_after_host_edit() {
        let h = host();
        let mut console = ConsoleFont::new(h.clone());
        for _ in 0..2 {
            assert!(matches!(
                console.apply(None, Some(22)),
                FontOutcome::Applied(_)
            ));
            assert_eq!(h.read().unwrap().height, 22);
            h.0.lock().unwrap().height = 27;
        }
    }

    #[test]
    fn regression_readback_failure_can_restore_only_our_change() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        struct Flaky(Host, AtomicUsize);
        impl Device for Flaky {
            fn read(&self) -> Result<Font, String> {
                if (1..=2).contains(&self.1.fetch_add(1, Ordering::Relaxed)) {
                    return Err("transient".into());
                }
                self.0.read()
            }
            fn set(&self, font: &Font) -> Result<(), String> {
                self.0.set(font)
            }
        }
        for external in [false, true] {
            let h = host();
            let mut guard = ConsoleFont::new(Flaky(h.clone(), AtomicUsize::new(0)));
            assert!(matches!(
                guard.apply(None, Some(22)),
                FontOutcome::Failed(_)
            ));
            if external {
                h.0.lock().unwrap().height = 27;
            }
            drop(guard);
            assert_eq!(h.read().unwrap().height, if external { 27 } else { 16 });
        }
    }

    #[test]
    fn pseudoconsole_is_unsupported() {
        assert!(!direct_console(true, false, "ConsoleWindowClass"));
        assert!(!direct_console(false, true, "ConsoleWindowClass"));
        assert!(!direct_console(true, true, "PseudoConsoleWindow"));
        assert!(direct_console(true, true, "ConsoleWindowClass"));
    }
    #[test]
    fn substitution_is_not_success() {
        let h = host();
        let before = h.read().unwrap();
        let mut guard = ConsoleFont::new(h.clone());
        assert!(matches!(
            guard.apply(Some("Missing"), Some(20)),
            FontOutcome::Substituted(_)
        ));
        assert_eq!(h.read().unwrap(), before);
    }
    #[test]
    fn long_face_is_not_truncated() {
        let h = host();
        let before = h.read().unwrap();
        let mut guard = ConsoleFont::new(h.clone());
        assert!(matches!(
            guard.apply(Some(&"𝕒".repeat(16)), None),
            FontOutcome::Failed(_)
        ));
        assert_eq!(h.read().unwrap(), before);
    }
    #[test]
    fn external_edit_wins() {
        let h = host();
        let mut guard = ConsoleFont::new(h.clone());
        guard.apply(None, Some(20));
        let mut external = h.read().unwrap();
        external.height = 27;
        h.set(&external).unwrap();
        guard.restore();
        drop(guard);
        assert_eq!(h.read().unwrap(), external);
    }
    #[test]
    fn reset_restores_baseline() {
        let h = host();
        let before = h.read().unwrap();
        let mut guard = ConsoleFont::new(h.clone());
        assert!(matches!(
            guard.apply(None, Some(20)),
            FontOutcome::Applied(_)
        ));
        assert_eq!(h.read().unwrap().height, 20);
        guard.apply(Some("Lucida Console"), None);
        assert_eq!(h.read().unwrap().height, 16);
        guard.apply(None, None);
        assert_eq!(h.read().unwrap(), before);
    }
    #[test]
    fn drop_restores_owned_change() {
        let h = host();
        let before = h.read().unwrap();
        let mut guard = ConsoleFont::new(h.clone());
        guard.apply(None, Some(20));
        drop(guard);
        assert_eq!(h.read().unwrap(), before);
    }
}
