//! Per-surface native preferences. A missing field is eligible for legacy import.
use super::{
    appearance::*,
    config::{validate_family, validate_theme_name, Edit, Surface, TextSize},
    tui_theme,
};
use notify::{RecursiveMode, Watcher};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, Read, Write},
    path::PathBuf,
};

pub type Subscription = notify::RecommendedWatcher;

#[derive(Clone, Debug)]
pub struct AppearanceStore {
    root: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Snapshot {
    version: u8,
    pub revision: u64,
    pub theme_revision: u64,
    // An empty family means explicit system inheritance, distinct from absent.
    family: Option<String>,
    pub size: Option<TextSize>,
    pub theme: Option<String>,
    scheme: Option<Scheme>,
    light: Option<LightAltitude>,
    dark: Option<DarkAltitude>,
    translucency: Option<Translucency>,
    roundness: Option<Roundness>,
    density: Option<Density>,
}

#[derive(Debug)]
pub enum Change {
    Import(Appearance),
    ImportTui(String),
    Edit(Edit),
    Axis(String, String),
    ResetAppearance,
}

fn invalid(error: impl ToString) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error.to_string())
}
impl Snapshot {
    fn empty() -> Self {
        Self {
            version: 1,
            revision: 0,
            theme_revision: 0,
            family: None,
            size: None,
            theme: None,
            scheme: None,
            light: None,
            dark: None,
            translucency: None,
            roundness: None,
            density: None,
        }
    }
    pub fn family(&self) -> Option<&str> {
        self.family.as_deref().filter(|s| !s.is_empty())
    }
    pub fn points(&self) -> Option<u8> {
        match self.size {
            Some(TextSize::Points(n)) => Some(n),
            _ => None,
        }
    }
    pub fn desktop(&self) -> Appearance {
        let mut a = Appearance {
            font_family: self.family().map(str::to_owned),
            scheme: self.scheme.unwrap_or_default(),
            light: self.light.unwrap_or_default(),
            dark: self.dark.unwrap_or_default(),
            translucency: self.translucency.unwrap_or_default(),
            roundness: self.roundness.unwrap_or_default(),
            density: self.density.unwrap_or_default(),
            ..Default::default()
        };
        a.set_text_size(self.size.unwrap_or_default());
        a
    }
    fn validate(&self, target: Surface) -> io::Result<()> {
        if self.version != 1
            || self.theme_revision > self.revision
            || self.revision > 9_007_199_254_740_991
        {
            return Err(invalid("unsupported appearance record version or revision"));
        }
        if let Some(name) = self.family() {
            validate_family(name).map_err(invalid)?;
        }
        if let Some(size) = self.size {
            size.validate(target).map_err(invalid)?;
        }
        if let Some(theme) = &self.theme {
            validate_theme_name(theme).map_err(invalid)?;
        }
        let desktop = self.scheme.is_some()
            || self.light.is_some()
            || self.dark.is_some()
            || self.roundness.is_some()
            || self.density.is_some()
            || self.translucency.is_some();
        if (target == Surface::Tui && desktop)
            || (target == Surface::Desktop && self.theme.is_some())
        {
            return Err(invalid("appearance target mismatch"));
        }
        Ok(())
    }
    fn merge(&mut self, target: Surface, change: Change) -> io::Result<()> {
        match change {
            Change::Import(a) if target == Surface::Desktop => {
                self.size.get_or_insert(a.text_size());
                self.family
                    .get_or_insert_with(|| a.font_family.unwrap_or_default());
                self.scheme.get_or_insert(a.scheme);
                self.light.get_or_insert(a.light);
                self.dark.get_or_insert(a.dark);
                self.translucency.get_or_insert(a.translucency);
                self.roundness.get_or_insert(a.roundness);
                self.density.get_or_insert(a.density);
            }
            Change::ImportTui(name) if target == Surface::Tui => {
                self.theme.get_or_insert(name);
            }
            Change::ResetAppearance if target == Surface::Desktop => {
                let mut clean = Self::empty();
                clean.revision = self.revision;
                clean.theme_revision = self.theme_revision;
                clean.merge(target, Change::Import(Appearance::default()))?;
                *self = clean;
            }
            Change::Axis(axis, value) if target == Surface::Desktop => {
                let mut prefs = super::PanelPrefs {
                    appearance: self.desktop(),
                    ..Default::default()
                };
                if !super::set_appearance(&mut prefs, &axis, &value) {
                    return Err(invalid("invalid appearance setting"));
                }
                let a = prefs.appearance;
                match axis.as_str() {
                    "scheme" => self.scheme = Some(a.scheme),
                    "light" => self.light = Some(a.light),
                    "dark" => self.dark = Some(a.dark),
                    "translucency" => self.translucency = Some(a.translucency),
                    "roundness" => self.roundness = Some(a.roundness),
                    "density" => self.density = Some(a.density),
                    "fontScale" | "fontSize" => self.size = Some(a.text_size()),
                    "fontFamily" => self.family = Some(a.font_family.unwrap_or_default()),
                    _ => return Err(invalid("not a shared appearance setting")),
                }
            }
            Change::Edit(edit) => {
                edit.validate(target).map_err(invalid)?;
                match edit {
                    Edit::Family(name) => self.family = Some(name.unwrap_or_default()),
                    Edit::Size(size) => self.size = Some(size),
                    Edit::ResetFont => {
                        self.family = Some(String::new());
                        self.size = Some(TextSize::System);
                    }
                    Edit::DesktopTheme {
                        scheme,
                        light,
                        dark,
                    } => {
                        self.scheme = Some(scheme);
                        self.light = light.or(self.light);
                        self.dark = dark.or(self.dark);
                    }
                    Edit::TuiTheme(name) => self.theme = Some(name),
                    Edit::ResetTheme if target == Surface::Tui => self.theme = Some("amber".into()),
                    Edit::ResetTheme => {
                        self.scheme = Some(Scheme::default());
                        self.light = Some(LightAltitude::default());
                        self.dark = Some(DarkAltitude::default());
                    }
                }
            }
            _ => return Err(invalid("invalid appearance target")),
        }
        self.validate(target)
    }
}
fn filename(target: Surface) -> &'static str {
    match target {
        Surface::Desktop => "desktop.json",
        Surface::Tui => "tui.json",
    }
}
impl AppearanceStore {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }
    pub fn local() -> io::Result<Self> {
        aleph_protocol::paths::aleph_home()
            .map(Self::new)
            .ok_or_else(|| io::Error::other("Aleph home unavailable"))
    }
    fn path(&self, target: Surface) -> PathBuf {
        self.root.join("appearance").join(filename(target))
    }
    pub fn read(&self, target: Surface) -> io::Result<Snapshot> {
        let path = self.path(target);
        let file = match fs::File::open(&path) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Snapshot::empty()),
            Err(e) => return Err(e),
        };
        let mut data = Vec::new();
        file.take(16385).read_to_end(&mut data)?;
        let decode = || {
            if data.len() > 16384 {
                return Err(invalid("appearance record too large"));
            }
            let value: Snapshot = serde_json::from_slice(&data).map_err(invalid)?;
            value.validate(target)?;
            Ok(value)
        };
        decode().map_err(|e| {
            invalid(format!(
                "{e}. Restore {} from a valid backup or use a compatible Aleph version.",
                path.display()
            ))
        })
    }
    pub fn update(
        &self,
        target: Surface,
        change: Change,
        allowed: impl Fn() -> bool,
    ) -> io::Result<Snapshot> {
        let check = || {
            if allowed() {
                Ok(())
            } else {
                Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "local connection changed",
                ))
            }
        };
        check()?;
        let path = self.path(target);
        let dir = path.parent().unwrap();
        fs::create_dir_all(dir)?;
        let lock = fs::File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(path.with_extension("lock"))?;
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(500);
        loop {
            match lock.try_lock() {
                Ok(()) => break,
                Err(fs::TryLockError::Error(error)) => return Err(error),
                Err(fs::TryLockError::WouldBlock) => {
                    check()?;
                    if std::time::Instant::now() >= deadline {
                        return Err(io::Error::new(
                            io::ErrorKind::WouldBlock,
                            "Appearance is being saved in another window. Retry shortly.",
                        ));
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
            }
        }
        check()?;
        let old = self.read(target)?;
        let mut next = old.clone();
        let explicit = matches!(change, Change::Edit(Edit::TuiTheme(_)));
        next.merge(target, change)?;
        let theme_changed = next.theme != old.theme;
        if let Some(name) = next.theme.as_deref().filter(|_| explicit || theme_changed) {
            tui_theme::load_data(&self.root, name).map_err(invalid)?;
        }
        if next == old {
            return Ok(old);
        }
        next.revision += 1;
        if theme_changed
            || next.scheme != old.scheme
            || next.dark != old.dark
            || next.light != old.light
        {
            next.theme_revision = next.revision;
        }
        next.validate(target)?;
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        tmp.write_all(&serde_json::to_vec(&next)?)?;
        tmp.as_file().sync_all()?;
        check()?;
        tmp.persist(path).map_err(|e| e.error)?;
        Ok(next)
    }
    pub fn watch(
        &self,
        target: Surface,
        mut wake: impl FnMut(Surface) + Send + 'static,
    ) -> io::Result<Subscription> {
        let dir = self.root.join("appearance");
        fs::create_dir_all(&dir)?;
        let store = self.clone();
        let mut seen = None;
        let mut watcher =
            notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
                let Ok(event) = event else { return };
                if event.kind.is_access() {
                    return;
                }
                if !event.need_rescan()
                    && !event
                        .paths
                        .iter()
                        .any(|p| p.file_name() == Some(filename(target).as_ref()))
                {
                    return;
                }
                // A rename can generate both To and Both. Only publish a new revision once.
                let revision = store.read(target).ok().map(|s| s.revision);
                if revision.is_none() || seen != revision {
                    seen = revision;
                    wake(target);
                }
            })
            .map_err(io::Error::other)?;
        watcher
            .watch(&dir, RecursiveMode::NonRecursive)
            .map_err(io::Error::other)?;
        Ok(watcher)
    }
}

#[cfg(test)]
mod store_contract {
    use super::*;
    use std::{sync::mpsc, time::Duration};
    use Surface::*;

    #[test]
    fn busy_writer_never_blocks_another_window_indefinitely() {
        let root = tempfile::tempdir().unwrap();
        let store = AppearanceStore::new(root.path().into());
        fs::create_dir(root.path().join("appearance")).unwrap();
        let lock = fs::File::create(store.path(Tui).with_extension("lock")).unwrap();
        lock.lock().unwrap();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let result = store.update(Tui, Change::Edit(Edit::ResetFont), || true);
            let _ = tx.send(result);
        });
        let error = rx
            .recv_timeout(Duration::from_secs(3))
            .unwrap()
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
        assert!(!root.path().join("appearance/tui.json").exists());
    }

    #[test]
    fn reset_before_import_and_noop() {
        let root = tempfile::tempdir().unwrap();
        let store = AppearanceStore::new(root.path().into());
        store
            .update(Desktop, Change::Edit(Edit::ResetFont), || true)
            .unwrap();
        let old = Appearance {
            font_family: Some("Test".into()),
            font_size: Some(19),
            dark: DarkAltitude::Andromeda,
            ..Default::default()
        };
        let first = store.update(Desktop, Change::Import(old), || true).unwrap();
        let again = store
            .update(Desktop, Change::Import(Appearance::default()), || true)
            .unwrap();
        assert_eq!(first, again);
        let a = first.desktop();
        assert_eq!(a.font_family, None);
        assert_eq!(a.font_size, None);
        assert_eq!(a.dark, DarkAltitude::Andromeda);
        assert_eq!(first.revision, 2);
        assert_eq!(store.read(Tui).unwrap().revision, 0);
    }
    #[test]
    fn merge_concurrent_edits_and_preserve_theme_revision() {
        let root = tempfile::tempdir().unwrap();
        let store = AppearanceStore::new(root.path().into());
        let theme = store
            .update(Tui, Change::Edit(Edit::TuiTheme("jade".into())), || true)
            .unwrap();
        std::thread::scope(|scope| {
            for edit in [
                Edit::Size(TextSize::Points(14)),
                Edit::Family(Some("Mono".into())),
            ] {
                let other = AppearanceStore::new(root.path().into());
                scope.spawn(move || other.update(Tui, Change::Edit(edit), || true).unwrap());
            }
        });
        let state = store.read(Tui).unwrap();
        assert_eq!(state.revision, 3);
        assert_eq!(state.theme_revision, theme.revision);
        assert_eq!(state.family(), Some("Mono"));
        assert_eq!(state.points(), Some(14));
        assert!(store
            .update(Tui, Change::Edit(Edit::TuiTheme("../jade".into())), || true)
            .is_err());
        assert_eq!(store.read(Tui).unwrap(), state);
    }
    #[test]
    fn refuse_damage_or_revoked_access() {
        let root = tempfile::tempdir().unwrap();
        let store = AppearanceStore::new(root.path().into());
        assert!(store
            .update(Tui, Change::ResetAppearance, || false)
            .is_err());
        assert!(!store.path(Tui).exists());
        store
            .update(Tui, Change::Edit(Edit::ResetFont), || true)
            .unwrap();
        let valid = fs::read_to_string(store.path(Tui)).unwrap();
        for data in [
            "{".to_owned(),
            valid.replace("\"version\":1", "\"version\":9"),
            valid.replace("system", "bad"),
        ] {
            assert_ne!(data, valid);
            fs::write(store.path(Tui), &data).unwrap();
            assert!(store
                .update(Tui, Change::Edit(Edit::ResetFont), || true)
                .is_err());
            assert_eq!(fs::read_to_string(store.path(Tui)).unwrap(), data);
        }
    }
    #[test]
    fn directory_subscription_survives_atomic_replace_and_drops() {
        let root = tempfile::tempdir().unwrap();
        let store = AppearanceStore::new(root.path().into());
        let (tx, rx) = mpsc::channel();
        let watch = store
            .watch(Tui, move |t| {
                let _ = tx.send(t);
            })
            .unwrap();
        for p in [12, 13] {
            store
                .update(Tui, Change::Edit(Edit::Size(TextSize::Points(p))), || true)
                .unwrap();
            assert_eq!(rx.recv_timeout(Duration::from_secs(4)).unwrap(), Tui);
            assert_eq!(store.read(Tui).unwrap().points(), Some(p));
        }
        drop(watch);
        assert!(matches!(
            rx.recv_timeout(Duration::from_secs(2)),
            Err(mpsc::RecvTimeoutError::Disconnected)
        ));
    }
}
