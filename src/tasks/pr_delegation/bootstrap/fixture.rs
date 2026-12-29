//! Trusted Linux launcher input. None of these controls are RPC parameters.
use super::*;
use crate::tasks::pr_delegation::registration::Manifest;
use serde::Deserialize;
use std::{
    collections::HashSet,
    fs,
    io::{Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Fixture {
    agents: BTreeMap<String, Uuid>,
    sources: Vec<Manifest>,
    #[serde(default)]
    clock: bool,
    #[serde(default)]
    barriers: bool,
    #[serde(default)]
    rollback: bool,
    read_ceiling: Option<u32>,
}

fn effective_uid() -> u32 {
    // SAFETY: geteuid has no preconditions.
    unsafe { libc::geteuid() }
}

fn input(path: &Path, max: u64) -> Result<Vec<u8>> {
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(|_| Error::InvalidTarget)?;
    let meta = file.metadata().map_err(|_| Error::InvalidTarget)?;
    if !meta.is_file()
        || meta.nlink() != 1
        || meta.mode() & 0o022 != 0
        || meta.uid() != effective_uid()
    {
        return Err(Error::InvalidTarget);
    }
    let mut data = Vec::new();
    file.take(max + 1)
        .read_to_end(&mut data)
        .map_err(|_| Error::InvalidTarget)?;
    if data.len() as u64 > max {
        return Err(Error::InvalidTarget);
    }
    Ok(data)
}

fn clock(path: &Path) -> Result<i64> {
    let bytes = input(path, 32)?;
    std::str::from_utf8(&bytes)
        .ok()
        .and_then(|value| value.trim().parse().ok())
        .filter(|time| *time >= 0)
        .ok_or(Error::InvalidTarget)
}

fn settings(root: &Path, fixture: &Fixture) -> Result<Settings> {
    let mut settings = if fixture.clock {
        let file = root.join("clock");
        clock(&file)?;
        // A corrupt clock cannot move the scheduler forward or grant a read.
        Settings::new(move || clock(&file).unwrap_or(i64::MIN))
    } else {
        Settings::new(|| chrono::Utc::now().timestamp_millis())
    };
    settings.read_ceiling = fixture.read_ceiling;
    if fixture.barriers {
        let root = root.to_owned();
        settings.barrier = Some(Arc::new(move |boundary, id| {
            let hold = root.join(format!("{boundary:?}.hold"));
            let reached = root.join(format!("{boundary:?}.reached"));
            Box::pin(async move {
                if hold.exists() {
                    let write = || -> std::io::Result<()> {
                        let mut marker = fs::OpenOptions::new()
                            .write(true)
                            .create_new(true)
                            .mode(0o600)
                            .open(&reached)?;
                        marker.write_all(id.0.as_bytes())
                    };
                    if let Err(error) = write() {
                        tracing::warn!(%error,?boundary,"QA barrier marker unavailable");
                    }
                    while hold.exists() {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                }
            })
        }));
    }
    Ok(settings)
}

pub(super) async fn load(
    config: &CronConfig,
    manager: Option<&McpManagerHandle>,
) -> Result<Option<Prepared>> {
    let Some(path) = std::env::var_os("ALEPH_PR_DELEGATION_QA").map(PathBuf::from) else {
        return Ok(None);
    };
    let manager = manager.ok_or(Error::Unavailable)?;
    let root = std::env::var_os("ALEPH_HOME")
        .map(PathBuf::from)
        .ok_or(Error::InvalidTarget)?;
    let meta = fs::symlink_metadata(&root).map_err(|_| Error::InvalidTarget)?;
    if !meta.is_dir()
        || meta.mode() & 0o077 != 0
        || meta.uid() != effective_uid()
        || root.parent().is_none()
        || root.canonicalize().ok().as_ref() != Some(&root)
        || path.parent() != Some(root.as_path())
        || path.file_name().is_none()
    {
        return Err(Error::InvalidTarget);
    }
    let db = PathBuf::from(config.expand_db_path());
    let safe_db = match db.canonicalize() {
        Ok(actual) => {
            actual.starts_with(&root)
                && fs::metadata(actual).is_ok_and(|m| m.is_file() && m.nlink() == 1)
        }
        Err(_) => {
            !db.is_symlink()
                && db
                    .parent()
                    .and_then(|path| path.canonicalize().ok())
                    .is_some_and(|parent| parent.starts_with(&root))
        }
    };
    if !safe_db {
        return Err(Error::InvalidTarget);
    }
    let store = Store::from_config(config)?;
    let owner = Exclusive::acquire(&store)?;
    let fixture: Fixture =
        serde_json::from_slice(&input(&path, 1_048_576)?).map_err(|_| Error::InvalidTarget)?;
    let mut ids = HashSet::new();
    let mut receivers = HashSet::new();
    let mut instances = HashSet::new();
    if fixture.sources.is_empty()
        || fixture.agents.is_empty()
        || fixture.agents.iter().any(|(id, stamp)| {
            !super::super::domain::valid_identifier(id)
                || stamp.is_nil()
                || !instances.insert(*stamp)
        })
        || fixture.sources.iter().any(|source| {
            source.root != root
                || source.definition.auto_start
                || !ids.insert(&source.definition.id)
                || !receivers.insert(&source.receiver)
                || !instances.insert(source.source_instance)
                || !instances.insert(source.destination_instance)
        })
    {
        return Err(Error::InvalidTarget);
    }
    let settings = settings(&root, &fixture)?;
    let mut sources = Vec::new();
    for manifest in fixture.sources {
        let registration = Registration::install(&store, &manifest)?;
        // Reserve the dedicated definition before startup publishes any MCP handle.
        registration.attach(manager).await?;
        sources.push(registration);
    }
    Ok(Some(Prepared {
        owner,
        manager: manager.clone(),
        sources,
        agents: fixture.agents,
        settings,
        file_clock: fixture.clock,
        rollback: fixture.rollback,
    }))
}
