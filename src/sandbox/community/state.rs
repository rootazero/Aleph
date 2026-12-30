use super::*;
use fs2::FileExt;
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{BufReader, BufWriter, Write};

#[derive(Debug, thiserror::Error)]
#[error("sandbox registry wait interrupted")]
pub(super) struct WaitInterrupted;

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

const AUDIT_BATCH: usize = 64;
type AuditDigest = [u8; 32];

#[derive(Serialize, Deserialize)]
struct AuditSegment {
    previous: Option<AuditDigest>,
    events: Vec<AuditEvent>,
}

fn read_segment(path: &Path) -> Result<Vec<u8>> {
    let mut file = open_state_file(path, File::options().read(true))?;
    let mut bytes = Vec::new();
    std::io::Read::read_to_end(&mut file, &mut bytes)?;
    Ok(bytes)
}

fn segment_path(root: &Path, digest: AuditDigest) -> PathBuf {
    root.join(format!("audit-{}.json", hex::encode(digest)))
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct State {
    pub revision: u64,
    pub sources: BTreeMap<String, Source>,
    pub bindings: Vec<Binding>,
    pub jobs: BTreeMap<Uuid, String>,
    pub cleanup_unconfirmed: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    audit_head: Option<AuditDigest>,
    pub audit: Vec<AuditEvent>,
}

impl State {
    // Publish immutable bytes before the registry rename. Only its committed
    // head is authoritative, even if a failed attempt used the same revision.
    fn archive(mut self, root: &Path) -> Result<Self> {
        let count = self.audit.len() / AUDIT_BATCH * AUDIT_BATCH;
        let tail = self.audit.split_off(count);
        let bytes = serde_json::to_vec(&AuditSegment {
            previous: self.audit_head,
            events: self.audit,
        })?;
        let digest = Sha256::digest(&bytes).into();
        let path = segment_path(root, digest);
        let mut temp = tempfile::NamedTempFile::new_in(root)?;
        #[cfg(windows)]
        windows_state::check_file(temp.as_file())?;
        temp.write_all(&bytes)?;
        temp.as_file().sync_all()?;
        if let Err(error) = temp.persist_noclobber(&path) {
            if error.error.kind() != std::io::ErrorKind::AlreadyExists {
                return Err(error.into());
            }
            ensure!(
                fs::symlink_metadata(&path)?.is_file() && read_segment(&path)? == bytes,
                "conflicting sandbox audit segment"
            );
        }
        #[cfg(unix)]
        File::open(root)?.sync_all()?;
        self.audit_head = Some(digest);
        self.audit = tail;
        Ok(self)
    }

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
        Binding::for_directory(&self.bindings, workspace)
    }
}

impl Binding {
    pub(super) fn for_directory<'a>(
        bindings: &'a [Self],
        workspace: &Directory,
    ) -> Result<Option<&'a Self>> {
        let mut matching = None;
        for binding in bindings {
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

/// Closing our descriptor alone can leave a flock alive in an unrelated
/// child between fork and exec. Only the acquiring process may unlock it.
pub(super) struct OwnedLock {
    file: File,
    owner: u32,
}

impl OwnedLock {
    fn exclusive(file: File) -> std::io::Result<Self> {
        FileExt::lock_exclusive(&file)?;
        Ok(Self {
            file,
            owner: std::process::id(),
        })
    }

    pub(super) fn try_exclusive(file: File) -> std::io::Result<Self> {
        FileExt::try_lock_exclusive(&file)?;
        Ok(Self {
            file,
            owner: std::process::id(),
        })
    }
}

impl Drop for OwnedLock {
    fn drop(&mut self) {
        if self.owner == std::process::id() {
            let _ = FileExt::unlock(&self.file);
        }
    }
}

pub(super) struct Locked {
    _lock: OwnedLock,
    pub state: State,
    path: PathBuf,
}

impl Locked {
    pub(super) fn into_review(self, root: &Path) -> Result<State> {
        let Self {
            mut state, _lock, ..
        } = self;
        // The snapshot pins immutable segments. Never hold the registry lock
        // while reconstructing a potentially long history for the operator.
        drop(_lock);
        state.audit.reverse();
        while let Some(digest) = state.audit_head {
            let path = segment_path(root, digest);
            ensure!(
                fs::symlink_metadata(&path)?.is_file(),
                "invalid sandbox audit file"
            );
            let bytes = read_segment(&path)?;
            ensure!(
                AuditDigest::from(Sha256::digest(&bytes)) == digest,
                "sandbox audit digest mismatch"
            );
            let segment: AuditSegment = serde_json::from_slice(&bytes)?;
            state.audit.extend(segment.events.into_iter().rev());
            state.audit_head = segment.previous;
        }
        state.audit.reverse();
        ensure!(
            state.audit.len() as u64 == state.revision
                && state
                    .audit
                    .iter()
                    .enumerate()
                    .all(|(i, event)| event.revision == i as u64 + 1),
            "incomplete sandbox audit history"
        );
        Ok(state)
    }

    pub fn save(&self) -> Result<()> {
        let parent = self
            .path
            .parent()
            .context("missing sandbox state directory")?;
        let archived = (self.state.audit.len() >= AUDIT_BATCH)
            .then(|| self.state.clone().archive(parent))
            .transpose()?;
        let mut temp = tempfile::NamedTempFile::new_in(parent)?;
        #[cfg(windows)]
        windows_state::check_file(temp.as_file())?;
        {
            let mut writer = BufWriter::new(&mut temp);
            serde_json::to_writer(&mut writer, archived.as_ref().unwrap_or(&self.state))?;
            writer.flush()?;
        }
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

// Verify Windows state on the same handle that will be read or locked.
pub(super) fn open_state_file(path: &Path, options: &mut fs::OpenOptions) -> std::io::Result<File> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path)?;
    #[cfg(windows)]
    windows_state::check_file(&file)?;
    Ok(file)
}

impl CommunityRegistry {
    fn lock_file(&self) -> Result<File> {
        ensure!(!self.absence_only, "relative user data root");
        #[cfg(windows)]
        self.verify_user_state()?;
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(&self.root)?;
        #[cfg(windows)]
        self.verify_user_state()?;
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
        Ok(open_state_file(
            &self.root.join("registry.lock"),
            &mut options,
        )?)
    }

    pub(super) fn lock(&self) -> Result<Locked> {
        self.read_locked(OwnedLock::exclusive(self.lock_file()?)?)
    }

    /// Never return a held lock to Tokio. A synchronous plugin save on the
    /// same executor can need that lock before it polls the result again.
    pub(super) async fn with_lock<T, F>(
        &self,
        active: impl Fn() -> bool + Clone + Send + 'static,
        mut operation: F,
    ) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&Self, Locked) -> Result<T> + Send + 'static,
    {
        use std::ops::ControlFlow::{Break, Continue};
        loop {
            ensure!(active(), WaitInterrupted);
            let registry = self.clone();
            let permitted = active.clone();
            // Each blocking task makes one attempt. Only a failed try-lock
            // returns the unstarted operation for a later retry.
            let attempt = tokio::task::spawn_blocking(move || {
                let lock = registry.lock_file()?;
                match OwnedLock::try_exclusive(lock) {
                    Ok(lock) => {
                        let locked = registry.read_locked(lock)?;
                        ensure!(permitted(), WaitInterrupted);
                        operation(&registry, locked).map(Break)
                    }
                    Err(e) if e.raw_os_error() == fs2::lock_contended_error().raw_os_error() => {
                        Ok(Continue(operation))
                    }
                    Err(e) => Err(e.into()),
                }
            })
            .await??;
            match attempt {
                Break(result) => return Ok(result),
                Continue(pending) => operation = pending,
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }

    fn read_locked(&self, lock: OwnedLock) -> Result<Locked> {
        let path = self.root.join("registry.json");
        let state = match fs::symlink_metadata(&path) {
            Ok(meta) => {
                ensure!(meta.is_file(), "invalid sandbox state file");
                serde_json::from_reader(BufReader::new(open_state_file(
                    &path,
                    File::options().read(true),
                )?))?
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
        let file =
            match open_state_file(&self.job_path(job), File::options().read(true).write(true)) {
                Ok(file) => file,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
                Err(e) => return Err(e.into()),
            };
        match OwnedLock::try_exclusive(file) {
            Ok(_probe) => Ok(false),
            Err(e) if e.raw_os_error() == fs2::lock_contended_error().raw_os_error() => Ok(true),
            Err(e) => Err(e.into()),
        }
    }
}

#[cfg(all(test, unix))]
#[test]
fn owned_lock_releases_even_while_an_inherited_descriptor_is_open() {
    let qa = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/qa/native-sandbox");
    fs::create_dir_all(&qa).unwrap();
    let file = tempfile::NamedTempFile::new_in(qa).unwrap();
    for blocking in [true, false] {
        let descriptor = file.reopen().unwrap();
        // A duplicate has the same open file description as a forked copy.
        let inherited = descriptor.try_clone().unwrap();
        let owner = if blocking {
            OwnedLock::exclusive(descriptor).unwrap()
        } else {
            OwnedLock::try_exclusive(descriptor).unwrap()
        };
        assert!(OwnedLock::try_exclusive(file.reopen().unwrap()).is_err());
        drop(owner);
        let _next = OwnedLock::try_exclusive(file.reopen().unwrap()).unwrap();
        drop(inherited);
    }
}
