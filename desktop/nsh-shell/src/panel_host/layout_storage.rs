//! Device-local Panel layouts with a durable write receipt.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, ErrorKind};
use std::path::Path;

use nsh_engine::HostCall;
use serde::Deserialize;
use serde_json::{Value, json};

pub(super) const READ: &str = "aleph.layout.read";
pub(super) const WRITE: &str = "aleph.layout.write";
const PREFIX: &str = "aleph.panel.layout.v1:";
const FILE: &str = "tab-layouts.json";

type Layouts = BTreeMap<String, String>;

#[derive(Deserialize)]
struct Request {
    key: String,
    value: Option<String>,
}

pub(super) fn dispatch(runtime: &tokio::runtime::Handle, mut call: HostCall) {
    let write = call.name() == WRITE;
    let Ok(request) = serde_json::from_value::<Request>(call.take_data()) else {
        return call.reject("Invalid Panel layout request");
    };
    if !request.key.starts_with(PREFIX)
        || request.key.len() > 4096
        || write != request.value.is_some()
        || request
            .value
            .as_ref()
            .is_some_and(|value| value.len() > 1_048_576)
    {
        return call.reject("Invalid Panel layout request");
    }
    runtime.spawn_blocking(move || {
        let result = nsh_engine::support_dir()
            .ok_or_else(|| io::Error::other("Panel data directory is unavailable"))
            .and_then(|root| {
                let dir = root.join(super::super::panel_surface::PANEL_APP_ID);
                match request.value {
                    Some(value) => save(&dir, request.key, value).map(|()| Value::Null),
                    None => read(&dir, &request.key).map(|value| json!(value)),
                }
            });
        match result {
            Ok(value) => call.resolve(value),
            Err(error) => call.reject(format!("Panel layout storage: {error}")),
        }
    });
}

fn read_file(path: &Path) -> io::Result<Layouts> {
    match File::open(path) {
        Ok(file) => serde_json::from_reader(io::BufReader::new(file)).map_err(io::Error::from),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(Layouts::new()),
        Err(error) => Err(error),
    }
}

fn read(dir: &Path, key: &str) -> io::Result<Option<String>> {
    if let Some(layout) = read_file(&dir.join(FILE))?.remove(key) {
        return Ok(Some(layout));
    }
    // The first durable write migrates this key from the ordinary NSH store.
    Ok(read_file(&dir.join("storage.json"))?.remove(key))
}

fn save(dir: &Path, key: String, value: String) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let lock = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("tab-layouts.lock"))?;
    lock.lock()?;
    let path = dir.join(FILE);
    let mut layouts = read_file(&path)?;
    layouts.insert(key, value);
    let mut staged = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer(staged.as_file_mut(), &layouts)?;
    staged.as_file().sync_all()?;
    staged.persist(path)?;
    #[cfg(unix)]
    File::open(dir)?.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durable_layout_overrides_the_legacy_key_and_preserves_other_identities() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        fs::write(
            dir.join("storage.json"),
            br#"{"old":"legacy","other":"unmigrated"}"#,
        )
        .unwrap();
        assert_eq!(read(dir, "old").unwrap().as_deref(), Some("legacy"));
        save(dir, "old".into(), "saved".into()).unwrap();
        save(dir, "new".into(), "separate".into()).unwrap();
        assert_eq!(read(dir, "old").unwrap().as_deref(), Some("saved"));
        assert_eq!(read(dir, "new").unwrap().as_deref(), Some("separate"));
        assert_eq!(read(dir, "other").unwrap().as_deref(), Some("unmigrated"));
        assert_eq!(read(dir, "absent").unwrap(), None);
    }

    #[test]
    fn unreadable_storage_is_an_error_and_keeps_its_content() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        fs::write(dir.join(FILE), b"corrupt").unwrap();
        assert!(read(dir, "old").is_err());
        assert!(save(dir, "old".into(), "replacement".into()).is_err());
        assert_eq!(fs::read(dir.join(FILE)).unwrap(), b"corrupt");
    }
}
