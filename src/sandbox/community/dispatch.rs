use super::*;
use aleph_slot_api::sandbox::Cleanup;
use fs2::FileExt;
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
    _owner: File,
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
        let mut locked = self.lock()?;
        let state = &mut locked.state;
        let workspace = Directory::read(selection.workspace())?;
        ensure!(
            state.binding(&workspace)? == Some(&selection.binding),
            "sandbox selection changed"
        );
        let snapshot = self.authorized(state, &selection.binding)?;
        let job = Uuid::new_v4();
        let owner = File::create_new(self.job_path(job))?;
        FileExt::lock_exclusive(&owner)?;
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
        let locked = self.registry.lock()?;
        let state = &locked.state;
        let binding = &self.selection.binding;
        ensure!(
            state.jobs.get(&self.job) == Some(&binding.id)
                && state.binding(&Directory::read(self.selection.workspace())?)? == Some(binding),
            "sandbox dispatch withdrawn"
        );
        let source = state
            .sources
            .get(&binding.id)
            .context("sandbox source unavailable")?;
        self.registry.require_enabled(source)?;
        ensure!(
            Directory::read(&source.root.path)? == source.root,
            "sandbox source changed"
        );
        Ok(())
    }

    /// File-backed so an offline CLI or another Core process can cancel us.
    pub async fn revoked(&self) {
        while self.check_current().is_ok() {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
    }

    pub fn finish(self, cleanup: Cleanup) -> Result<()> {
        let mut locked = self.registry.lock()?;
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
