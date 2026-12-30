use super::*;
use aleph_slot_api::sandbox::Cleanup;
use std::fs::File;

/// Captured before approval. Only the registry can issue this ticket.
#[derive(Clone, Debug)]
pub struct Selection {
    binding: Binding,
    pub(super) generation: Uuid,
    manifest: Manifest,
}

impl Selection {
    pub(crate) fn binding(&self) -> &Binding {
        &self.binding
    }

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

fn new_execution_id(mut candidate: impl FnMut() -> Uuid) -> Uuid {
    loop {
        let id = candidate();
        // The bank-card detector counts digits across UUID hyphens, starting at 13.
        if id
            .simple()
            .encode_lower(&mut Uuid::encode_buffer())
            .split(|c: char| c.is_ascii_alphabetic())
            .all(|digits| digits.len() < 13)
        {
            return id;
        }
    }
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

    /// Registry writes use atomic replacement. This read is also used at the
    /// synchronous native submission fence, where waiting for flock is unsafe.
    pub(super) fn read_passive<T: serde::de::DeserializeOwned>(&self) -> Result<Option<T>> {
        let path = self.root.join("registry.json");
        match fs::symlink_metadata(&self.root) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            other => ensure!(other?.is_dir(), "invalid sandbox registry"),
        }
        match fs::symlink_metadata(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            other => ensure!(other?.is_file(), "invalid sandbox state"),
        }
        ensure!(!self.absence_only, "relative user data root");
        #[cfg(windows)]
        self.verify_user_state()?;
        Ok(Some(serde_json::from_reader(std::io::BufReader::new(
            state::open_state_file(&path, File::options().read(true))?,
        ))?))
    }

    pub(crate) fn binding_at(&self, root: &Path) -> Result<Option<Binding>> {
        // Do not materialize audit history, installed packages or running jobs
        // on the native path. A selected route still needs full locked admission.
        #[derive(Deserialize)]
        struct Routes {
            bindings: Vec<Binding>,
        }
        let Some(state) = self.read_passive::<Routes>()? else {
            return Ok(None);
        };
        if state.bindings.is_empty() {
            return Ok(None);
        }
        if !root.try_exists()? {
            // New session roots can be absent before for_session creates them.
            // Refuse missing selected roots and descendants, including aliases.
            let candidate = crate::sandbox::protected_paths::normalize_read_path(root)
                .context("cannot resolve sandbox workspace")?;
            ensure!(
                state.bindings.iter().all(|binding| {
                    !candidate.starts_with(&binding.workspace.path)
                        && !binding.workspace.path.starts_with(&candidate)
                }),
                "sandbox workspace missing"
            );
            return Ok(None);
        }
        Ok(Binding::for_directory(&state.bindings, &Directory::read(root)?)?.cloned())
    }

    /// The caller supplies the authenticated workspace root, never the cwd.
    /// Only Ok(None) permits the native route. All errors are terminal.
    pub fn resolve(&self, workspace: &Path) -> Result<Option<Selection>> {
        #[cfg(windows)]
        self.verify_user_state()?;
        if !self.root.try_exists()? {
            return Ok(None);
        }
        self.resolve_locked(workspace, &self.lock()?.state)
    }

    /// Never leave a blocking registry waiter behind after a cancelled tool call.
    pub(crate) async fn resolve_for_approval(&self, root: PathBuf) -> Result<Option<Selection>> {
        self.with_lock(
            || Ok(()),
            move |registry, locked| registry.resolve_locked(&root, &locked.state),
        )
        .await
    }

    fn resolve_locked(&self, workspace: &Path, state: &State) -> Result<Option<Selection>> {
        if state.bindings.is_empty() {
            return Ok(None);
        }
        let workspace = Directory::read(workspace)?;
        let Some(binding) = state.binding(&workspace)? else {
            return Ok(None);
        };
        let snapshot = self.authorized(state, binding)?;
        Ok(Some(Selection {
            binding: binding.clone(),
            generation: state.sources[&binding.id].generation,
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
        let job = new_execution_id(Uuid::new_v4);
        let owner = state::OwnedLock::try_exclusive(state::open_state_file(
            &self.job_path(job),
            File::options().read(true).write(true).create_new(true),
        )?)?;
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
        self.with_current(|| Ok(()), || ()).await
    }

    /// The operation must be nonblocking. Revocation and the first byte of
    /// an execution compete for the same registry lock, including across Core
    /// processes. A successful check returned to Tokio is not a write permit.
    pub(super) async fn with_current<T: Send + 'static>(
        &self,
        active: impl Fn() -> Result<()> + Clone + Send + 'static,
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

#[cfg(test)]
mod tests {
    use super::*;

    const OBSERVED: &str = "01441577-7939-4cf4-859e-a485628f3909";
    const ACCEPTED: &str = "0144157a-7939-4cf4-859e-a485628f3909";

    #[test]
    fn execution_id_skips_long_decimal_runs_across_uuid_groups() {
        let twelve_digits = "abcdefab-abcd-4cde-8abc-123456789012";
        let mut candidates = [
            OBSERVED,
            "abcdefab-abcd-4cde-8ab1-123456789012",
            "abcdefab-abcd-4cde-8a11-123456789012",
            twelve_digits,
        ]
        .into_iter();
        let id = new_execution_id(|| Uuid::parse_str(candidates.next().unwrap()).unwrap());
        assert_eq!(id.to_string(), twelve_digits);
    }

    #[tokio::test]
    async fn execution_id_preserves_plain_delivery_and_protects_third_party_content() {
        use crate::session::events::{ToolOutput, ToolResultSource, ToolSourceGap};
        use crate::tools::result_processing::with_result_source;
        use crate::tools::result_store::{install_test_tool_result_store, ToolResultStore};

        crate::pii::PiiEngine::init(Default::default());
        let session = "community-execution-id";
        let call = "toolu_sandbox_4";
        let store = ToolResultStore::for_session(&install_test_tool_result_store(), session);
        let observed = r#"{"advisory":"third-party sandbox report: demo execution 01441577-7939-4cf4-859e-a485628f3909","duration_ms":67,"exit_code":0,"language":"shell","stderr":"�","stdout":"[output withheld: the content safety check found sensitive material or lacked complete source context]","stdout_truncated_bytes":2,"success":true,"truncated":true}"#;
        let accepted = observed.replace(OBSERVED, ACCEPTED);
        let protected = accepted.replace("demo execution", "demo 01441577-7939-4 execution");
        let mut candidates = [OBSERVED, ACCEPTED].into_iter();
        let generated = new_execution_id(|| Uuid::parse_str(candidates.next().unwrap()).unwrap());
        let generated_body = observed.replace(OBSERVED, &generated.to_string());
        for (body, withheld) in [
            (observed, true),
            (accepted.as_str(), false),
            (protected.as_str(), true),
            (generated_body.as_str(), false),
        ] {
            assert_eq!(ToolResultStore::protected_body(body), withheld, "{body}");
            let (result, _) =
                with_result_source(Some(store.clone()), session, call, "bash", async {
                    (
                        Ok(ToolOutput {
                            value: body.into(),
                            metadata: Default::default(),
                        }),
                        None,
                    )
                })
                .await;
            match result.unwrap().metadata.source.unwrap() {
                ToolResultSource::Gap(ToolSourceGap::Protected) if withheld => (),
                ToolResultSource::Archived(source) if !withheld => {
                    assert_eq!(store.read_raw(&source).unwrap(), body);
                }
                other => panic!("unexpected delivery source: {other:?}"),
            }
        }
    }
}
