//! Workspace checks, execution environment and final dispatch preparation.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use crate::sandbox::capabilities::NetworkPolicy;
use crate::sandbox::hooks::{SandboxHookContext, SandboxHookResult};
use crate::sandbox::{context, dns, SandboxCommand, SandboxError};

use super::{
    normalize_path, proxy::maybe_spawn_proxy, resolve_owned_root, sandbox_env_tag, ActiveProxy,
    DispatchPaths, PreparedCommand, SessionWorkspace, WorkspaceSandbox,
};

pub(super) fn timed_out(elapsed: Duration) -> SandboxError {
    SandboxError::Timeout {
        elapsed_ms: elapsed.as_millis().try_into().unwrap_or(u64::MAX),
        partial_stdout: Vec::new(),
        partial_stderr: Vec::new(),
        drain_incomplete: false,
    }
}

pub(super) fn check_budget() -> Result<(), SandboxError> {
    match crate::sandbox::exec_approval::budget::expired_elapsed() {
        Some(elapsed) => Err(timed_out(elapsed)),
        None => Ok(()),
    }
}

impl WorkspaceSandbox {
    pub(super) async fn prepare_workspace(
        &self,
        cmd: &SandboxCommand,
        native: bool,
    ) -> Result<(Arc<SessionWorkspace>, DispatchPaths, Option<String>), SandboxError> {
        let workspace = context::current_exec_workspace_binding();
        let owned_path = workspace
            .as_ref()
            .filter(|binding| binding.is_owned_worktree())
            .map(context::ExecWorkspace::root);
        let owned_root = owned_path.map(resolve_owned_root).transpose()?;

        let confirmation = match self.hooks.run_before(&SandboxHookContext::new(cmd)).await {
            SandboxHookResult::Allow => None,
            SandboxHookResult::Confirm { reason } => Some(reason),
            SandboxHookResult::Deny { reason } => {
                return Err(SandboxError::CapabilityDenied { reason });
            }
        };

        check_budget()?;
        let jail_root = owned_root
            .clone()
            .unwrap_or_else(|| self.jail_root_for(&cmd.session_id, workspace.as_ref()));
        let ws = self
            .for_session(&cmd.session_id, jail_root, owned_root.is_some())
            .await?;

        // The requested cwd in LEXICAL form (`.`/`..` folded, every symlink
        // component still spelled out as the caller wrote it). Kept next to the
        // resolved `cwd` below because canonicalisation erases exactly the
        // components that make a path swappable, and the post-approval
        // re-validation has to re-walk the path as it was asked for.
        let requested_cwd = match &cmd.cwd {
            // rust-doctor-disable-next-line excessive-clone
            None => ws.cwd.clone(),
            Some(p) => normalize_path(p, &ws.cwd),
        };

        let approved_cwd = if cmd.cwd.is_none() {
            // The session workspace root itself. Handed to the driver in the
            // same lexical form the rest of the policy is built from —
            // deliberately NOT canonicalised, because `execution_policy` derives its
            // writable-root rules from this exact string and rewriting
            // `/var/…` to `/private/var/…` here would change the profile, not
            // just the working directory.
            requested_cwd.clone()
        } else {
            // Canonicalize before the containment check: a symlink
            // inside the workspace can satisfy a purely lexical
            // `starts_with` check while resolving to a target
            // outside the jail. Both sides are canonicalized so the
            // comparison is symlink-aware; a cwd that cannot be
            // resolved (missing directory / dangling link) is
            // treated as outside and denied.
            //
            // This verdict is only true as of *now*: if this call goes on to
            // wait for a human at the approval gate below, it is re-taken by
            // `revalidate_cwd_containment` before the path is used.
            let real_root = tokio::fs::canonicalize(&ws.cwd).await.map_err(|_| {
                SandboxError::CapabilityDenied {
                    reason: "workspace root cannot be resolved".into(),
                }
            })?;
            tokio::fs::canonicalize(&requested_cwd)
                .await
                .ok()
                .filter(|real| real.starts_with(&real_root))
                .ok_or_else(|| SandboxError::CapabilityDenied {
                    reason: "cwd outside workspace root".into(),
                })?
        };

        let paths = DispatchPaths {
            native_registry: if native { self.registry.clone() } else { None },
            workspace_root: ws.cwd.clone(),
            requested_cwd,
            approved_cwd,
            owned_root: owned_path.map(Path::to_owned).zip(owned_root),
        };
        Ok((ws, paths, confirmation))
    }

    pub(super) async fn prepare_environment(
        &self,
        cmd: &mut SandboxCommand,
        managed: bool,
    ) -> Result<Option<ActiveProxy>, SandboxError> {
        // A managed proxy rewrites the network policy to loopback before DNS
        // resolution. Its guard also owns the Linux bridge when present.
        let active_proxy = maybe_spawn_proxy(&self.os_driver, cmd).await?;
        dns::resolve_hosts_in_capabilities(&mut cmd.capabilities).await?;
        if managed {
            self.refuse_managed_fork(cmd)?;
        }
        Ok(active_proxy)
    }

    pub(super) async fn prepare_dispatch(
        &self,
        mut cmd: SandboxCommand,
        dispatch_paths: DispatchPaths,
        startup_deadline: Option<tokio::time::Instant>,
        active_proxy: Option<ActiveProxy>,
    ) -> Result<PreparedCommand, SandboxError> {
        // Effective wall-clock timeout, most-specific first: an explicit
        // per-command `timeout` wins; else the capability-level `timeout_secs`
        // override (the documented per-call ceiling); else the sandbox-wide
        // default. This is the single authoritative timeout for execution:
        // `SandboxCapabilities.timeout_secs` is the only timeout carrier — no
        // OS-profile timeout is derived or enforced.
        let timeout = cmd
            .timeout
            .or_else(|| cmd.capabilities.timeout_secs.map(Duration::from_secs))
            .unwrap_or(self.default_timeout);
        let started = tokio::time::Instant::now();
        let command_deadline = started.checked_add(timeout).ok_or_else(|| {
            SandboxError::ExecutionFailed("sandbox command timeout is out of range".into())
        })?;
        let deadline =
            startup_deadline.map_or(command_deadline, |fixed| fixed.min(command_deadline));
        let timed_out = || timed_out(started.elapsed());
        let provider_generation =
            tokio::time::timeout_at(deadline, self.os_driver.prepare_execution())
                .await
                .map_err(|_| timed_out())??;
        let timeout = deadline.saturating_duration_since(tokio::time::Instant::now());
        if timeout.is_zero() {
            return Err(timed_out());
        }

        // Recheck after approval, proxy/DNS work and backend startup. The provider
        // uses these same facts after waiting for transport admission.
        let reverified = dispatch_paths.revalidate()?;
        // An implicit cwd retains the lexical root used by the policy.
        let cwd = if cmd.cwd.is_some() {
            reverified
        } else {
            dispatch_paths.approved_cwd.clone()
        };
        let owned_root = dispatch_paths.owned_root.as_ref().map(|(_, root)| root);
        let policy_root = owned_root.unwrap_or(&cwd);
        let mut profile = self
            .os_driver
            .execution_policy(&cmd.capabilities, policy_root)?;
        profile.provider_generation = provider_generation;
        if let Some(root) = owned_root {
            cmd.env.insert(
                "CARGO_TARGET_DIR".into(),
                root.join("target").to_string_lossy().into_owned(),
            );
        }
        profile.dispatch_paths = Some(dispatch_paths);

        // Codex-inspired child-process annotations: spawned processes can
        // detect they're running under a sandbox without round-tripping
        // through any API. Useful for scripts that adapt behaviour
        // (e.g. skip network probes when network is denied). We inject
        // here — after capability check / DNS resolution, before driver
        // run — so the env reflects the actual posture this call executes
        // under. Caller-supplied env wins if it set the same keys
        // explicitly; otherwise we annotate.
        let env_tag = sandbox_env_tag(self.os_driver.platform());
        cmd.env
            .entry("ALEPH_SANDBOX".to_string())
            .or_insert_with(|| env_tag.to_string());
        if matches!(cmd.capabilities.network, NetworkPolicy::None) {
            cmd.env
                .entry("ALEPH_SANDBOX_NETWORK_DISABLED".to_string())
                .or_insert_with(|| "1".to_string());
        }

        Ok(PreparedCommand {
            cmd,
            cwd,
            profile,
            timeout,
            active_proxy,
        })
    }
}
