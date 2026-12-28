use super::*;
use aleph_slot_api::sandbox::Cleanup;
use std::fs::File;

/// Captured before approval. Only the registry can issue this ticket.
#[derive(Clone, Debug)]
pub struct Selection {
    binding: Binding,
    manifest: Manifest,
}

impl Selection {
    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }
    pub fn workspace(&self) -> &Path {
        &self.binding.workspace.path
    }
}

/// Keeps the exact verified snapshot and the cross-process job lock alive.
/// Dropping without finish leaves a durable, unconfirmed cleanup record.
pub struct Dispatch {
    registry: CommunityRegistry,
    selection: Selection,
    snapshot: Snapshot,
    job: Uuid,
    _owner: state::OwnedLock,
}

impl CommunityRegistry {
    fn check_cleanup(&self, state: &State, id: &str) -> Result<()> {
        ensure!(
            !state.cleanup_unconfirmed.contains(id),
            "sandbox cleanup unconfirmed"
        );
        for (&job, owner) in &state.jobs {
            if owner == id {
                ensure!(self.running(job)?, "sandbox cleanup unconfirmed");
            }
        }
        Ok(())
    }

    /// The caller supplies the authenticated workspace root, never the cwd.
    /// Only Ok(None) permits the native route. All errors are terminal.
    pub fn resolve(&self, workspace: &Path) -> Result<Option<Selection>> {
        if !self.root.try_exists()? {
            return Ok(None);
        }
        let locked = self.lock()?;
        if locked.state.bindings.is_empty() {
            return Ok(None);
        }
        let workspace = Directory::read(workspace)?;
        let Some(binding) = locked.state.binding(&workspace)? else {
            return Ok(None);
        };
        let snapshot = self.authorized(&locked.state, binding)?;
        Ok(Some(Selection {
            binding: binding.clone(),
            manifest: snapshot.manifest,
        }))
    }

    fn authorized(&self, state: &State, binding: &Binding) -> Result<Snapshot> {
        self.check_cleanup(state, &binding.id)?;
        let grant = binding
            .grant
            .as_ref()
            .context("sandbox authorization withdrawn")?;
        let source = state
            .sources
            .get(&binding.id)
            .context("sandbox source unavailable")?;
        self.require_enabled(source)?;
        let snapshot = Snapshot::read(&self.root, source)?;
        ensure!(
            snapshot.manifest.id == binding.id
                && snapshot.digest(source, &binding.workspace)? == grant.digest,
            "sandbox content changed"
        );
        Ok(snapshot)
    }

    /// Recheck after approval, just before dispatch. A newer authorization
    /// cannot be substituted, even if its content digest happens to match.
    pub fn begin(&self, selection: &Selection) -> Result<Dispatch> {
        self.begin_locked(selection, self.lock()?)
    }

    pub(super) fn begin_locked(
        &self,
        selection: &Selection,
        mut locked: state::Locked,
    ) -> Result<Dispatch> {
        let state = &mut locked.state;
        let workspace = Directory::read(selection.workspace())?;
        ensure!(
            state.binding(&workspace)? == Some(&selection.binding),
            "sandbox selection changed"
        );
        let snapshot = self.authorized(state, &selection.binding)?;
        let job = Uuid::new_v4();
        let owner = state::OwnedLock::try_exclusive(File::create_new(self.job_path(job))?)?;
        state.jobs.insert(job, selection.binding.id.clone());
        state.record(&selection.binding.id, "begin")?;
        locked.save()?;
        Ok(Dispatch {
            registry: self.clone(),
            selection: selection.clone(),
            snapshot,
            job,
            _owner: owner,
        })
    }
}

impl Dispatch {
    pub fn entry(&self) -> &Path {
        &self.snapshot.entry
    }
    pub fn execution_id(&self) -> Uuid {
        self.job
    }
    pub fn selection(&self) -> &Selection {
        &self.selection
    }

    pub fn check_current(&self) -> Result<()> {
        Self::check_locked(
            &self.registry,
            &self.selection,
            self.job,
            &self.registry.lock()?,
        )
    }

    pub(super) async fn check_current_async(&self) -> Result<()> {
        self.with_current(|| true, || ()).await
    }

    /// The operation must be nonblocking. Revocation and the first byte of
    /// an execution compete for the same registry lock, including across Core
    /// processes. A successful check returned to Tokio is not a write permit.
    pub(super) async fn with_current<T: Send + 'static>(
        &self,
        active: impl Fn() -> bool + Clone + Send + 'static,
        operation: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T> {
        let selection = self.selection.clone();
        let job = self.job;
        self.registry
            .with_lock(active, move |registry, locked| {
                Self::check_locked(registry, &selection, job, &locked)?;
                Ok(operation())
            })
            .await
    }

    fn check_locked(
        registry: &CommunityRegistry,
        selection: &Selection,
        job: Uuid,
        locked: &state::Locked,
    ) -> Result<()> {
        let state = &locked.state;
        let binding = &selection.binding;
        ensure!(
            state.jobs.get(&job) == Some(&binding.id)
                && state.binding(&Directory::read(selection.workspace())?)? == Some(binding),
            "sandbox dispatch withdrawn"
        );
        let source = state
            .sources
            .get(&binding.id)
            .context("sandbox source unavailable")?;
        registry.require_enabled(source)?;
        ensure!(
            Directory::read(&source.root.path)? == source.root,
            "sandbox source changed"
        );
        Ok(())
    }

    /// File-backed so an offline CLI or another Core process can cancel us.
    pub async fn revoked(&self) {
        while self.check_current_async().await.is_ok() {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
    }

    pub fn finish(self, cleanup: Cleanup) -> Result<()> {
        let locked = self.registry.lock()?;
        self.finish_locked(cleanup, locked)
    }

    pub(super) fn finish_locked(self, cleanup: Cleanup, mut locked: state::Locked) -> Result<()> {
        let state = &mut locked.state;
        let id = state
            .jobs
            .remove(&self.job)
            .context("unknown sandbox job")?;
        if cleanup == Cleanup::Unconfirmed {
            state.cleanup_unconfirmed.insert(id.clone());
        }
        state.record(
            &id,
            if cleanup == Cleanup::Confirmed {
                "finished"
            } else {
                "cleanup-unconfirmed"
            },
        )?;
        locked.save()?;
        drop(self._owner);
        fs::remove_file(self.registry.job_path(self.job))?;
        Ok(())
    }
}
