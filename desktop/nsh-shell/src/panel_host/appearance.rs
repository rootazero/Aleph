//! Local-only preference I/O. Never route through the connected Gateway.
use super::{HostCall, Shared};
use serde::Deserialize;
use serde_json::{json, Value};
use shared_ui_logic::prefs::{self, native::AppearanceStore, Edit};
use std::sync::{mpsc, Arc};

pub(super) const READ: &str = "aleph.appearance.read";
pub(super) const EDIT: &str = "aleph.appearance.edit";
pub(super) const CHANGED: &str = "aleph.appearance.changed";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Read {
    legacy: Option<String>,
}

fn request(store: &AppearanceStore, name: &str, data: Value) -> Result<Value, String> {
    let snapshot = match name {
        READ => {
            let read: Read = serde_json::from_value(data).map_err(|e| e.to_string())?;
            let legacy = read
                .legacy
                .as_deref()
                .map(|text| prefs::restore(Some(text)));
            if let Some(repair) = legacy.as_ref().and_then(|restored| restored.repair) {
                return Err(match repair {
                    prefs::PrefsRepair::Corrupt => {
                        "Corrupt Panel preferences. Repair before importing.".into()
                    }
                    prefs::PrefsRepair::UnknownVersion(version) => {
                        format!("Unsupported Panel preferences version {version}. Import skipped.")
                    }
                });
            }
            store.snapshot(legacy.as_ref().map(|restored| &restored.prefs))
        }
        EDIT => store.commit(serde_json::from_value::<Edit>(data).map_err(|e| e.to_string())?),
        _ => return Err("Unknown appearance request".into()),
    };
    snapshot.map(|s| json!(s)).map_err(|e| e.to_string())
}

pub(super) fn bind(shared: &Arc<Shared>) -> std::io::Result<()> {
    // A single receiver keeps edits in submission order even under filesystem contention.
    let (tx, rx) = mpsc::channel::<HostCall>();
    let weak = Arc::downgrade(shared);
    std::thread::Builder::new()
        .name("panel-appearance".into())
        .spawn(move || {
            let Some(home) = aleph_protocol::paths::aleph_home() else {
                for call in rx {
                    call.reject("Aleph home unavailable");
                }
                return;
            };
            let store = AppearanceStore::open(home);
            let watch = store.watch(move || {
                if let Some(shared) = weak.upgrade() {
                    let _ = shared.host.send(CHANGED, Value::Null);
                }
            });
            for mut call in rx {
                let data = call.take_data();
                match request(&store, call.name(), data) {
                    Ok(mut snapshot) => {
                        if let Err(error) = &watch {
                            if let Some(warnings) = snapshot["warnings"].as_array_mut() {
                                warnings.push(json!(error.to_string()));
                            }
                        }
                        call.resolve(snapshot);
                    }
                    Err(message) => call.reject(message),
                }
            }
        })?;
    for name in [READ, EDIT] {
        let tx = tx.clone();
        shared.host.handle(name, move |call| {
            if let Err(error) = tx.send(call) {
                error.0.reject("Appearance host stopped");
            }
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appearance_invalid_legacy_leaves_desktop_importable_after_repair() {
        for legacy in ["{", r#"{"version":99,"appearance":{"scheme":"dark"}}"#] {
            let dir = tempfile::tempdir().unwrap();
            let store = AppearanceStore::open(dir.path().into());
            let error = request(&store, READ, json!({"legacy":legacy})).unwrap_err();
            assert!(error.contains("preferences"));
            assert!(!dir.path().join("appearance-v1.json").exists());
            let fixed = json!({"version":1,"appearance":{"fontFamily":"Recovered"}});
            let snapshot = request(&store, READ, json!({"legacy":fixed.to_string()})).unwrap();
            assert_eq!(snapshot["desktop"]["family"], "Recovered");
        }
    }

    #[test]
    fn appearance_import_and_reset_preserve_the_other_target() {
        let dir = tempfile::tempdir().unwrap();
        let store = AppearanceStore::open(dir.path().into());
        let legacy =
            json!({"version":1,"appearance":{"fontFamily":"Example 字体","fontScale":"large"}});
        let read = json!({"legacy":legacy.to_string()});
        let before = request(&store, READ, read.clone()).unwrap();
        assert_eq!(before["desktop"]["family"], "Example 字体");
        request(&store, EDIT, json!({"op":"tuiSize","value":15})).unwrap();
        request(&store, EDIT, json!({"op":"resetFont","target":"desktop"})).unwrap();
        let after = request(&store, READ, read).unwrap();
        assert_eq!(after["desktop"]["size"], Value::Null);
        assert_eq!(after["desktop"]["family"], Value::Null);
        assert_eq!(after["tui"]["size"], 15);
        assert!(after["revision"].as_u64() > before["revision"].as_u64());
    }

    #[test]
    fn appearance_host_rejects_untyped_or_out_of_range_edits() {
        let dir = tempfile::tempdir().unwrap();
        let store = AppearanceStore::open(dir.path().into());
        for data in [
            json!({"op":"scheme","value":"dark","path":"other"}),
            json!({"op":"desktopSize","value":{"custom":49}}),
            json!({"op":"family","target":"desktop"}),
        ] {
            assert!(request(&store, EDIT, data).is_err());
        }
        assert_eq!(dir.path().read_dir().unwrap().count(), 0);
    }
}
