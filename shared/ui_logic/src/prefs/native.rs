//! Native appearance preferences shared by local Panel and TUI instances.
use super::{
    apply_edit, parse_palette,
    tui_theme::{Preset, MAX_THEME_BYTES},
    AppearancePrefs, DesktopPrefs, Edit, PanelPrefs, Surface, ThemeName, TuiPrefs,
};
use notify::{RecommendedWatcher, RecursiveMode, Watcher};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{Map, Value};
use std::{
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

const NAME: &str = "appearance-v1.json";

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("appearance storage: {0}")]
    Io(#[from] io::Error),
    #[error("invalid appearance-v1.json: {0}")]
    Json(#[from] serde_json::Error),
    #[error("appearance watcher: {0}")]
    Watch(#[from] notify::Error),
    #[error("{0}")]
    Invalid(String),
}

#[derive(Debug, Clone, Serialize)]
pub struct Snapshot {
    pub revision: u64,
    pub desktop: DesktopPrefs,
    pub tui: TuiPrefs,
    pub warnings: Vec<String>,
    #[serde(skip)]
    pub invalid_tui_theme: bool,
}

impl Snapshot {
    pub fn prefs(&self) -> AppearancePrefs {
        AppearancePrefs {
            desktop: self.desktop.clone(),
            tui: self.tui.clone(),
        }
    }
}

// Absent fields may still be imported. A present null marks an explicit reset.
#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct Document {
    revision: u64,
    desktop: Map<String, Value>,
    tui: Map<String, Value>,
    #[serde(flatten)]
    other: Map<String, Value>,
}

fn project<T: DeserializeOwned + Default>(
    fields: &Map<String, Value>,
    target: &str,
    warnings: &mut Vec<String>,
) -> T {
    if let Ok(prefs) = T::deserialize(Value::Object(fields.clone())) {
        return prefs;
    }
    let mut valid = Map::new();
    for (field, value) in fields {
        let one = Map::from_iter([(field.clone(), value.clone())]);
        if T::deserialize(Value::Object(one)).is_ok() {
            valid.insert(field.clone(), value.clone());
        } else {
            warnings.push(format!("Ignored invalid {target}.{field}"));
        }
    }
    T::deserialize(Value::Object(valid)).unwrap_or_default()
}

fn patch(doc: &mut Document, edit: Edit) -> Result<(), StoreError> {
    // Each edit fully specifies the fields copied below, including explicit resets.
    let mut prefs = AppearancePrefs::default();
    let target = edit.target();
    let fields: &[&str] = match &edit {
        Edit::Family { .. } => &["family"],
        Edit::DesktopSize { .. } | Edit::TuiSize { .. } => &["size"],
        Edit::ResetFont { .. } => &["family", "size"],
        Edit::Scheme { .. } => &["scheme"],
        Edit::Light { .. } => &["scheme", "light"],
        Edit::Dark { .. } => &["scheme", "dark"],
        Edit::TuiTheme { .. }
        | Edit::ResetTheme {
            target: Surface::Tui,
        } => &["theme"],
        Edit::ResetTheme {
            target: Surface::Desktop,
        } => &["scheme", "light", "dark"],
    };
    apply_edit(&mut prefs, edit).map_err(|e| StoreError::Invalid(e.to_string()))?;
    let (raw, values) = match target {
        Surface::Desktop => (&mut doc.desktop, serde_json::to_value(&prefs.desktop)?),
        Surface::Tui => (&mut doc.tui, serde_json::to_value(&prefs.tui)?),
    };
    for &key in fields {
        raw.insert(key.into(), values[key].clone());
    }
    Ok(())
}

pub fn read_bounded(path: &Path) -> Result<String, String> {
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

#[derive(Clone, Debug)]
pub struct AppearanceStore {
    home: PathBuf,
}

impl AppearanceStore {
    pub fn open(home: PathBuf) -> Self {
        Self { home }
    }

    pub fn snapshot(&self, legacy: Option<&PanelPrefs>) -> Result<Snapshot, StoreError> {
        self.update(legacy, None)
    }

    pub fn commit(&self, edit: Edit) -> Result<Snapshot, StoreError> {
        if let Edit::TuiTheme { value } = &edit {
            let name = value.as_str();
            if Preset::parse(name).is_none() {
                let text = read_bounded(&self.home.join("themes").join(format!("{name}.json")))
                    .map_err(StoreError::Invalid)?;
                parse_palette(name, &text).map_err(StoreError::Invalid)?;
            }
        }
        self.update(None, Some(edit))
    }

    fn update(
        &self,
        legacy: Option<&PanelPrefs>,
        edit: Option<Edit>,
    ) -> Result<Snapshot, StoreError> {
        fs::create_dir_all(&self.home)?;
        // The lock must survive replacement of the JSON file on all platforms.
        let guard = File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(self.home.join("appearance-v1.lock"))?;
        guard.lock()?;
        let path = self.home.join(NAME);
        let mut doc: Document = match fs::read(&path) {
            Ok(bytes) => {
                if !bytes.trim_ascii_start().starts_with(b"{") {
                    return Err(StoreError::Invalid("Expected an appearance object".into()));
                }
                serde_json::from_slice(&bytes)?
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Document::default(),
            Err(e) => return Err(e.into()),
        };
        let mut dirty = false;
        let mut warnings = Vec::new();
        if let Some(panel) = legacy {
            if let Value::Object(fields) = serde_json::to_value(DesktopPrefs::from(panel))? {
                for (k, v) in fields {
                    doc.desktop.entry(k).or_insert_with(|| {
                        dirty = true;
                        v
                    });
                }
            }
        }
        if !doc.tui.contains_key("theme") {
            let legacy_path = self.home.join("tui-theme");
            if legacy_path.try_exists()? {
                match read_bounded(&legacy_path).and_then(|s| {
                    ThemeName::try_from(s.trim().to_owned()).map_err(|e| e.to_string())
                }) {
                    Ok(theme) => {
                        doc.tui.insert("theme".into(), serde_json::to_value(theme)?);
                        dirty = true;
                    }
                    Err(e) => warnings.push(format!("Ignored tui-theme: {e}")),
                }
            }
        }
        if let Some(edit) = edit {
            patch(&mut doc, edit)?;
            if doc.tui.contains_key("theme") {
                warnings.clear();
            }
            dirty = true;
        }
        if dirty {
            doc.revision = doc
                .revision
                .checked_add(1)
                .ok_or_else(|| StoreError::Invalid("Appearance revision overflow".into()))?;
            let mut tmp = NamedTempFile::new_in(&self.home)?;
            serde_json::to_writer(&mut tmp, &doc)?;
            tmp.as_file().sync_all()?;
            tmp.persist(&path).map_err(|e| e.error)?;
        }
        Ok(Snapshot {
            revision: doc.revision,
            desktop: project(&doc.desktop, "desktop", &mut warnings),
            tui: project(&doc.tui, "tui", &mut warnings),
            invalid_tui_theme: doc
                .tui
                .get("theme")
                .is_some_and(|v| ThemeName::deserialize(v).is_err()),
            warnings,
        })
    }

    pub fn watch(
        &self,
        wake: impl Fn() + Send + 'static,
    ) -> Result<RecommendedWatcher, StoreError> {
        fs::create_dir_all(&self.home)?;
        let mut watcher = notify::recommended_watcher(
            move |result: notify::Result<notify::Event>| match result {
                Ok(e) if e.kind.is_access() => {}
                Ok(e)
                    if !e.need_rescan()
                        && !e.paths.iter().any(|p| p.file_name() == Some(NAME.as_ref())) => {}
                _ => wake(),
            },
        )?;
        watcher.watch(&self.home, RecursiveMode::NonRecursive)?;
        Ok(watcher)
    }
}
