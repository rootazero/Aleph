use super::*;
use aleph_protocol::worktrees::{
    PreviewPort, PreviewPreset, SetWorktreeSettings, WorktreeSettings,
};
use std::path::Component;

impl WorktreeService {
    pub(super) fn check_private_path(&self, actor: &str, path: &Path) -> Result<(), WorktreeError> {
        if self
            .store
            .private_worktree_paths(Some(actor))?
            .iter()
            .any(|other| path.starts_with(other))
        {
            return Err(WorktreeError::Forbidden);
        }
        Ok(())
    }

    pub(crate) async fn set_settings(
        &self,
        actor: &str,
        users: &crate::gateway::security::store::SecurityStore,
        mut input: SetWorktreeSettings,
    ) -> Result<WorktreeSettings, WorktreeError> {
        let authorize = || {
            let project = authz::project_for(&self.store, &input.project_id.0, Some(actor))
                .ok_or(WorktreeError::Forbidden)?;
            if !authz::manageable(&project, Some(actor), Some(users)) {
                return Err(WorktreeError::Forbidden);
            }
            self.workspace(actor, &input.project_id)
        };
        let workspace = authorize()?;
        if let Some(path) = &input.default_parent {
            let common = git::repository(&workspace.project_root).await?;
            let parent = create::parent(&workspace, &common, Some(path))?;
            // Project settings must never publish a creator's own private location.
            if self
                .store
                .private_worktree_paths(None)?
                .iter()
                .any(|path| parent.starts_with(path))
            {
                return Err(WorktreeError::Forbidden);
            }
            input.default_parent = Some(git::text(&parent)?.to_owned());
        }
        let mut names = std::collections::HashSet::new();
        for preset in &input.preview_presets {
            if !names.insert(preset.name.trim()) || !valid_preset(preset) {
                return Err(WorktreeError::InvalidRequest);
            }
        }
        if authorize()? != workspace {
            return Err(WorktreeError::Conflict);
        }
        self.store.save_worktree_settings(input)
    }
}

fn valid_preset(preset: &PreviewPreset) -> bool {
    !preset.name.trim().is_empty()
        && !preset.executable.trim().is_empty()
        && !preset.executable.contains('\0')
        && !preset.args.iter().any(|arg| arg.contains('\0'))
        && !preset.cwd.contains('\0')
        && Path::new(&preset.cwd)
            .components()
            .all(|part| matches!(part, Component::Normal(_) | Component::CurDir))
        && preset.readiness_path.starts_with('/')
        && !preset.readiness_path.starts_with("//")
        && !preset.readiness_path.contains(['\\', '\r', '\n', '\0'])
        && match &preset.port {
            PreviewPort::Fixed { port } => *port != 0,
            PreviewPort::Environment { variable } => {
                !variable.is_empty()
                    && variable.bytes().enumerate().all(|(i, c)| {
                        c == b'_' || c.is_ascii_alphabetic() || (i > 0 && c.is_ascii_digit())
                    })
            }
            PreviewPort::Argument { placeholder } => {
                !placeholder.is_empty()
                    && preset
                        .args
                        .iter()
                        .map(|arg| arg.matches(placeholder.as_str()).count())
                        .sum::<usize>()
                        == 1
            }
        }
}
