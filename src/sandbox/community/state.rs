use super::*;
use fs2::FileExt;
use std::fs::File;
use std::io::Write;

#[cfg(test)]
tokio::task_local! {
    pub(super) static FAIL_REGISTRY_WRITE: PathBuf;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditEvent {
    pub revision: u64,
    pub id: String,
    pub action: String,
    pub at: std::time::SystemTime,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct State {
    pub revision: u64,
    pub sources: BTreeMap<String, Source>,
    pub bindings: Vec<Binding>,
    pub jobs: BTreeMap<Uuid, String>,
    pub cleanup_unconfirmed: BTreeSet<String>,
    pub audit: Vec<AuditEvent>,
}

impl State {
    pub fn check_revision(&self, revision: u64) -> Result<()> {
        ensure!(self.revision == revision, "stale sandbox revision");
        Ok(())
    }
    pub fn record(&mut self, id: &str, action: &str) -> Result<()> {
        self.revision = self
            .revision
            .checked_add(1)
            .context("sandbox revision exhausted")?;
        self.audit.push(AuditEvent {
            revision: self.revision,
            id: id.to_owned(),
            action: action.to_owned(),
            at: std::time::SystemTime::now(),
        });
        Ok(())
    }
    pub fn revoke(&mut self, id: &str) {
        for binding in &mut self.bindings {
            if binding.id == id {
                binding.grant = None;
            }
        }
    }
    pub fn idle(&self, id: &str) -> Result<()> {
        ensure!(
            !self.cleanup_unconfirmed.contains(id) && !self.jobs.values().any(|job| job == id),
            "sandbox jobs require cleanup"
        );
        Ok(())
    }
    pub fn binding(&self, workspace: &Directory) -> Result<Option<&Binding>> {
        let mut matching = None;
        for binding in &self.bindings {
            if binding.workspace.overlaps(workspace) {
                ensure!(
                    matching.is_none() && binding.workspace == *workspace,
                    "workspace identity changed or roots overlap"
                );
                matching = Some(binding);
            }
        }
        Ok(matching)
    }
}

pub(super) struct Locked {
    _lock: File,
    pub state: State,
    path: PathBuf,
}

impl Locked {
    pub fn save(&self) -> Result<()> {
        let parent = self
            .path
            .parent()
            .context("missing sandbox state directory")?;
        let mut temp = tempfile::NamedTempFile::new_in(parent)?;
        serde_json::to_writer(&mut temp, &self.state)?;
        temp.flush()?;
        temp.as_file().sync_all()?;
        #[cfg(test)]
        if FAIL_REGISTRY_WRITE
            .try_with(|path| path == &self.path)
            .unwrap_or(false)
        {
            anyhow::bail!("injected registry write failure");
        }
        temp.persist(&self.path)?;
        #[cfg(unix)]
        if let Err(error) = File::open(parent).and_then(|dir| dir.sync_all()) {
            // Rename already committed. Do not roll the installed package back.
            tracing::warn!(%error,"Failed to flush sandbox registry directory");
        }
        Ok(())
    }
}

impl CommunityRegistry {
    pub(super) fn lock(&self) -> Result<Locked> {
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(&self.root)?;
        let meta = fs::symlink_metadata(&self.root)?;
        ensure!(meta.is_dir(), "invalid sandbox state directory");
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            ensure!(
                meta.uid() == unsafe { libc::geteuid() } && meta.mode() & 0o077 == 0,
                "sandbox state directory must be private"
            );
        }
        let mut options = File::options();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NOFOLLOW).mode(0o600);
        }
        let lock = options.open(self.root.join("registry.lock"))?;
        FileExt::lock_exclusive(&lock)?;
        let path = self.root.join("registry.json");
        let state = match fs::symlink_metadata(&path) {
            Ok(meta) => {
                ensure!(meta.is_file(), "invalid sandbox state file");
                serde_json::from_reader(File::open(&path)?)?
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => State::default(),
            Err(e) => return Err(e.into()),
        };
        Ok(Locked {
            _lock: lock,
            path,
            state,
        })
    }

    /// Sample each job once under the same registry lock used for begin and
    /// finish. A job still live at this sample must block acknowledgement,
    /// even if its owner releases the file lock immediately afterwards.
    pub(super) fn lock_for_review(&self) -> Result<Locked> {
        let mut locked = self.lock()?;
        let mut lost = Vec::new();
        for &job in locked.state.jobs.keys() {
            if !self.running(job)? {
                lost.push(job);
            }
        }
        if !lost.is_empty() {
            for job in &lost {
                let id = locked
                    .state
                    .jobs
                    .remove(job)
                    .context("unknown sandbox job")?;
                locked.state.cleanup_unconfirmed.insert(id.clone());
                // Each disappearance invalidates the last review, including a
                // second job lost while its source was already blocked.
                locked.state.record(&id, "cleanup-unconfirmed")?;
            }
            locked.save()?;
            for job in lost {
                let _ = fs::remove_file(self.job_path(job));
            }
        }
        Ok(locked)
    }

    pub(super) fn job_path(&self, job: Uuid) -> PathBuf {
        self.root.join(format!("job-{job}"))
    }

    // The OS releases this separate lock on process death. A persisted job
    // without its owner remains blocked until the operator verifies cleanup.
    pub(super) fn running(&self, job: Uuid) -> Result<bool> {
        let file = match File::options()
            .read(true)
            .write(true)
            .open(self.job_path(job))
        {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(e.into()),
        };
        match FileExt::try_lock_exclusive(&file) {
            Ok(()) => Ok(false),
            Err(e) if e.raw_os_error() == fs2::lock_contended_error().raw_os_error() => Ok(true),
            Err(e) => Err(e.into()),
        }
    }
}
