//! Lossless projection of a foreground command already approved by Core.
use super::{Directory, Selection};
use crate::sandbox::{protected_paths, NetworkPolicy, SandboxCommand, SandboxConfig, SandboxError};
use aleph_slot_api::sandbox::{
    CoreFrame, EnvironmentVariable, Execution, Filesystem, Mode, Network, PolicyFeature,
    MAX_FRAME_BYTES,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use std::{
    num::{NonZeroU16, NonZeroU64},
    path::{Path, PathBuf},
};
use tokio::time::Instant;
use uuid::Uuid;

/// Core supplies the explicit foreground mode, canonical paths and existing
/// absolute deadline. Do not pass a native environment or an active proxy.
pub struct CommunityRequest {
    pub mode: Mode,
    pub command: SandboxCommand,
    pub cwd: PathBuf,
    pub policy_root: PathBuf,
    pub config: SandboxConfig,
    pub deadline: Instant,
}

fn unsupported(feature: &str) -> SandboxError {
    SandboxError::UnsupportedPolicy {
        platform: "community",
        feature: feature.into(),
        reason: "not representable by the selected sandbox adapter".into(),
    }
}

fn relative(root: &Path, path: &Path) -> Result<String, SandboxError> {
    let path = path
        .strip_prefix(root)
        .map_err(|_| unsupported("host path"))?;
    if path.as_os_str().is_empty() {
        return Ok(".".into());
    }
    let text = path.to_str().ok_or_else(|| unsupported("non-UTF-8 path"))?;
    Ok(if cfg!(windows) {
        text.replace('\\', "/")
    } else {
        text.into()
    })
}

fn filesystem(workspace: &Path, req: &CommunityRequest) -> Result<Filesystem, SandboxError> {
    let root = &req.policy_root;
    let caps = &req.command.capabilities;
    let grants = |paths: &[PathBuf]| {
        std::iter::once(root)
            .chain(paths)
            .map(|path| {
                if !path.starts_with(root)
                    || protected_paths::normalize_read_path(path).as_ref() != Some(path)
                {
                    return Err(unsupported("additional host path or symlink"));
                }
                relative(workspace, path)
            })
            .collect::<Result<Vec<_>, _>>()
    };
    let mut protected_read_paths = Vec::new();
    for path in crate::builtin_tools::file_ops::protected_read_paths() {
        let resolved = protected_paths::normalize_read_path(&path)
            .ok_or_else(|| unsupported("protected host path"))?;
        for protected in [path, resolved] {
            if protected_paths::read_paths_overlap(root, &protected) {
                let name = relative(workspace, &protected)?;
                if !protected_read_paths.contains(&name) {
                    protected_read_paths.push(name);
                }
            }
        }
    }
    let metadata =
        protected_paths::protected_paths_for(std::iter::once(root).chain(&caps.fs_write));
    Ok(Filesystem {
        read: grants(&caps.fs_read)?,
        write: grants(&caps.fs_write)?,
        protected_read_paths,
        protected_write_paths: metadata
            .iter()
            .map(|path| relative(workspace, path))
            .collect::<Result<_, _>>()?,
        deny_read_globs: req.config.deny_read_globs.clone(),
    })
}

impl Selection {
    /// Preflight only. Does not reserve a job, start a peer, or consume approval.
    pub fn validate_request(&self, req: &CommunityRequest) -> Result<(), SandboxError> {
        self.prepare(req).map(|_| ())
    }

    pub(super) fn prepare(&self, req: &CommunityRequest) -> Result<Prepared, SandboxError> {
        let cfg = &req.config;
        let cmd = &req.command;
        let caps = &cmd.capabilities;
        if !cfg.enabled {
            return Err(SandboxError::Disabled);
        }
        // std::process does not guarantee a Windows handle allowlist. The
        // native provider's restricted launcher is private to that process.
        if cfg!(windows) {
            return Err(unsupported("Windows adapter handle isolation"));
        }
        if !self.manifest().modes.contains(&req.mode)
            || !matches!(
                (req.mode, cmd.tool_name.as_str()),
                (Mode::Bash, "bash")
                    | (Mode::CodeExec, "code_exec:python" | "code_exec:javascript")
            )
        {
            return Err(unsupported("foreground mode"));
        }
        let linux = &cfg.linux;
        let windows = &cfg.windows;
        if !cfg.allow_unix_sockets.is_empty()
            || cfg.dangerously_allow_all_unix_sockets
            || linux.require_landlock
            || linux.require_cgroups
            || !linux.cgroup_enabled
            || !linux.mount_proc
            || !linux.no_new_privs
            || !linux.include_platform_defaults
            || windows.require_app_container
            || windows.require_restricted_token
            || !windows.use_app_container
            || !windows.use_restricted_token
            || !windows.use_job_object
        {
            return Err(unsupported("native sandbox policy"));
        }
        let require = |feature: PolicyFeature| {
            if self.manifest().policy_features.contains(&feature) {
                Ok(())
            } else {
                Err(unsupported(&format!("{feature:?}")))
            }
        };
        for feature in [
            PolicyFeature::Filesystem,
            PolicyFeature::ProtectedPaths,
            PolicyFeature::Subprocess,
            PolicyFeature::ResourceLimits,
        ] {
            require(feature)?;
        }
        if cfg.allow_local_binding {
            require(PolicyFeature::LocalBinding)?;
        }
        let network = match &caps.network {
            NetworkPolicy::None => {
                require(PolicyFeature::NetworkNone)?;
                Network::None {}
            }
            NetworkPolicy::AllowAll => {
                require(PolicyFeature::NetworkAllowAll)?;
                Network::AllowAll {}
            }
            NetworkPolicy::AllowHosts { hosts } => {
                require(PolicyFeature::NetworkAllowHosts)?;
                Network::AllowHosts {
                    hosts: hosts.clone(),
                }
            }
            NetworkPolicy::LoopbackPorts { ports } => {
                require(PolicyFeature::NetworkLoopbackPorts)?;
                Network::LoopbackPorts {
                    ports: ports
                        .iter()
                        .map(|p| NonZeroU16::new(*p).ok_or_else(|| unsupported("loopback port")))
                        .collect::<Result<_, _>>()?,
                }
            }
        };
        let mut env = Vec::new();
        for (name, value) in &cmd.env {
            if name != "ALEPH_TOOL_NAME" || value != &cmd.tool_name {
                return Err(unsupported("environment, credentials or proxy"));
            }
            require(PolicyFeature::Environment)?;
            env.push(EnvironmentVariable {
                name: name.clone(),
                value: value.clone(),
            });
        }
        if cmd.stdin.is_some() {
            require(PolicyFeature::Stdin)?;
        }
        if cmd
            .stdin
            .as_ref()
            .is_some_and(|bytes| bytes.len() > MAX_FRAME_BYTES)
            || cmd.program.len() > MAX_FRAME_BYTES
            || cmd.args.iter().map(String::len).sum::<usize>() > MAX_FRAME_BYTES
        {
            return Err(unsupported("execute frame size"));
        }
        let paths = req.paths()?;
        if let Some(cwd) = &cmd.cwd {
            let path = self.workspace().join(cwd);
            if path != req.cwd {
                return Err(unsupported("conflicting command cwd"));
            }
        }
        let execution = Execution {
            execution_id: Uuid::nil().to_string(),
            mode: req.mode,
            program: cmd.program.clone(),
            args: cmd.args.clone(),
            workspace_root: self
                .workspace()
                .to_str()
                .ok_or_else(|| unsupported("workspace"))?
                .into(),
            cwd: relative(self.workspace(), &req.cwd)?,
            env,
            stdin_base64: cmd.stdin.as_ref().map(|bytes| STANDARD.encode(bytes)),
            filesystem: filesystem(self.workspace(), req)?,
            network,
            allow_local_binding: cfg.allow_local_binding,
            spawn_subprocess: caps.spawn_subprocess,
            max_memory_mb: caps.max_memory_mb,
            cpu_quota_percent: linux.cpu_quota_percent,
            max_pids: linux.max_pids,
            max_active_processes: Some(windows.max_active_processes),
            remaining_ms: NonZeroU64::MAX,
            max_output_bytes: cfg.max_output_bytes as u64,
        };
        // Check the public decoder too, including strict path and collection rules.
        let frame = CoreFrame::Execute(Box::new(execution));
        let bytes = serde_json::to_vec(&frame).map_err(|_| unsupported("execute frame"))?;
        if bytes.len() > MAX_FRAME_BYTES || serde_json::from_slice::<CoreFrame>(&bytes).is_err() {
            return Err(unsupported("execute frame"));
        }
        Ok(Prepared { frame, paths })
    }
}

pub(super) struct Prepared {
    pub frame: CoreFrame,
    pub paths: [Directory; 2],
}

impl CommunityRequest {
    pub(super) fn paths(&self) -> Result<[Directory; 2], SandboxError> {
        if !self.cwd.starts_with(&self.policy_root) {
            return Err(unsupported("cwd outside policy root"));
        }
        let canonical = |path: &Path| {
            Directory::read(path)
                .ok()
                .filter(|dir| dir.path == path)
                .ok_or_else(|| unsupported("canonical working directory"))
        };
        Ok([canonical(&self.policy_root)?, canonical(&self.cwd)?])
    }
}
