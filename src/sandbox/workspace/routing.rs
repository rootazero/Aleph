//! The workspace identity comes from Core. Tool arguments never select a backend.
use super::{approval, SandboxCommand, SandboxError, WorkspaceSandbox};
use crate::sandbox::{
    community::{Binding, CommunityError, CommunityRegistry, CommunityRequest, Directory},
    context::{self, ExecWorkspace},
    exec_approval::gate::APPROVAL_WAIT,
    provider::SandboxProvider,
    ForegroundCommand, ForegroundResult, Sandbox, SandboxConfig,
};
use aleph_slot_api::sandbox::RejectionReason;
use std::{
    cell::Cell,
    future::{poll_fn, Future},
    path::{Path, PathBuf},
    sync::Arc,
    task::Poll,
};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

fn unavailable() -> SandboxError {
    SandboxError::BackendUnavailable {
        platform: "community",
        reason: "third-party sandbox selection unavailable or changed".into(),
    }
}

fn unsupported(feature: &str) -> SandboxError {
    SandboxError::UnsupportedPolicy {
        platform: "community",
        feature: feature.into(),
        reason: "the selected third-party sandbox cannot serve this mode or policy".into(),
    }
}

pub(super) fn verify_native(registry: &CommunityRegistry, root: &Path) -> Result<(), SandboxError> {
    if registry
        .binding_at(root)
        .map_err(|_| unavailable())?
        .is_some()
    {
        return Err(unavailable());
    }
    Ok(())
}

// Tool-level approvals can precede the sandbox's own capability gate.
#[derive(Clone)]
enum ApprovedRoot {
    Directory(PathBuf),
    // The native policy resolves an owned checkout's parent aliases.
    Owned(Directory),
}

#[derive(Clone)]
pub(crate) struct ApprovalRoute {
    expected: Option<(ApprovedRoot, Option<Binding>)>,
    admission: Option<(Arc<SandboxProvider>, CancellationToken)>,
    cancel: CancellationToken,
}
tokio::task_local! { static APPROVAL_ROUTE: ApprovalRoute; }
impl ApprovalRoute {
    pub(crate) fn capture(
        cancel: CancellationToken,
        registry: Option<&CommunityRegistry>,
        owner: impl FnOnce() -> Option<Arc<SandboxProvider>>,
    ) -> Result<Self, SandboxError> {
        let Some(workspace) = context::current_exec_workspace_binding() else {
            return Ok(Self {
                expected: None,
                admission: None,
                cancel,
            });
        };
        let root = workspace.root();
        let binding = registry
            .ok_or_else(unavailable)?
            .binding_at(root)
            .map_err(|_| unavailable())?;
        let admission = if binding.is_some() {
            let provider = owner().ok_or_else(unavailable)?;
            let generation = provider.community_admission()?;
            Some((provider, generation))
        } else {
            None
        };
        let approved = if workspace.is_owned_worktree() {
            ApprovedRoot::Owned(Directory::read(root).map_err(|_| unavailable())?)
        } else {
            ApprovedRoot::Directory(root.to_owned())
        };
        Ok(Self {
            expected: Some((approved, binding)),
            admission,
            cancel,
        })
    }

    fn community_admission(
        provider: &Arc<SandboxProvider>,
    ) -> Result<CancellationToken, SandboxError> {
        APPROVAL_ROUTE
            .try_with(|route| {
                let (owner, generation) = route.admission.as_ref().ok_or_else(unavailable)?;
                if !Arc::ptr_eq(owner, provider) || generation.is_cancelled() {
                    return Err(unavailable());
                }
                Ok(generation.clone())
            })
            .unwrap_or_else(|_| provider.community_admission())
    }

    pub(crate) fn carry<F: std::future::Future>(
        cancel: CancellationToken,
        operation: F,
    ) -> impl std::future::Future<Output = F::Output> {
        let route = APPROVAL_ROUTE.try_with(Clone::clone).ok();
        async move {
            match route {
                Some(mut route) => {
                    route.cancel = cancel;
                    route.scope(operation).await
                }
                None => operation.await,
            }
        }
    }
    pub(crate) async fn scope<T>(self, operation: impl std::future::Future<Output = T>) -> T {
        APPROVAL_ROUTE.scope(self, operation).await
    }
    fn verify(root: &Path, current: Option<&Binding>) -> Result<(), SandboxError> {
        let matches = APPROVAL_ROUTE
            .try_with(|route| match &route.expected {
                None => current.is_none(),
                Some((approved, binding)) => {
                    binding.as_ref() == current
                        && match approved {
                            ApprovedRoot::Directory(path) => root == path,
                            ApprovedRoot::Owned(directory) => {
                                Directory::read(root).as_ref().ok() == Some(directory)
                            }
                        }
                }
            })
            .unwrap_or(true);
        if !matches {
            return Err(unavailable());
        }
        Ok(())
    }
}

impl WorkspaceSandbox {
    #[cfg(test)]
    pub(crate) fn with_registry(mut self, registry: CommunityRegistry) -> Self {
        self.registry = Some(registry);
        self
    }

    pub(crate) fn with_community(
        mut self,
        cfg: SandboxConfig,
        provider: Arc<SandboxProvider>,
    ) -> Self {
        self.community = Some((cfg, provider));
        self
    }

    pub(super) fn command_root(&self, cmd: &SandboxCommand) -> PathBuf {
        self.jail_root_for(
            &cmd.session_id,
            context::current_exec_workspace_binding().as_ref(),
        )
    }

    fn binding(&self, root: &Path) -> Result<Option<Binding>, SandboxError> {
        let binding = self
            .registry
            .as_ref()
            .ok_or_else(unavailable)?
            .binding_at(root)
            .map_err(|_| unavailable())?;
        ApprovalRoute::verify(root, binding.as_ref())?;
        Ok(binding)
    }

    pub(super) fn require_native(&self, root: &Path, mode: &str) -> Result<(), SandboxError> {
        if let Some(binding) = self.binding(root)? {
            return Err(if binding.grant.is_none() {
                unavailable()
            } else {
                unsupported(mode)
            });
        }
        Ok(())
    }

    pub(super) async fn route_foreground(
        &self,
        request: ForegroundCommand<'_>,
    ) -> Result<ForegroundResult, SandboxError> {
        let root = self.command_root(&request.command);
        let Some(binding) = self.binding(&root)? else {
            return Ok(self.execute(request.into_native()).await.into());
        };
        if !matches!(
            context::current_exec_workspace_binding(),
            Some(ExecWorkspace::Directory(_))
        ) {
            return Err(unsupported("workspace provenance"));
        }
        let (cfg, provider) = self.community.as_ref().ok_or_else(unavailable)?;
        let shutdown = ApprovalRoute::community_admission(provider)?;
        let cancel = APPROVAL_ROUTE
            .try_with(|route| route.cancel.clone())
            .unwrap_or_default();
        let registry = self.registry.as_ref().ok_or_else(unavailable)?;
        let grant = binding.grant.as_ref().ok_or_else(unavailable)?;
        let budget = request
            .command
            .timeout
            .or_else(|| {
                request
                    .command
                    .capabilities
                    .timeout_secs
                    .map(std::time::Duration::from_secs)
            })
            .unwrap_or(self.default_timeout);
        let started = Instant::now();
        let deadline = started
            .checked_add(budget)
            .ok_or_else(|| unsupported("deadline"))?;
        let prepare = async {
            let ticket = registry
                .resolve_for_approval(root)
                .await
                .map_err(|_| unavailable())?
                .ok_or_else(unavailable)?;
            if ticket.binding() != &binding {
                return Err(unavailable());
            }
            let (ws, paths, confirmation) = self.prepare_workspace(&request.command, false).await?;
            let cwd = paths.revalidate()?;
            let mut config = cfg.clone();
            config.enabled = true; // The live provider, not the startup snapshot, owns the switch.
            config.max_output_bytes = self.max_output_bytes;
            let mut req = CommunityRequest {
                mode: request.mode,
                command: request.command,
                policy_root: cwd.clone(),
                cwd,
                config,
                deadline,
            };
            req.command.cwd = Some(req.cwd.clone());
            ticket.validate_request(&req)?;
            let pinned = req.paths()?;
            if let Some(reason) = confirmation {
                approval::confirm_command(
                    &self.approval_gate,
                    &req.command,
                    &req.cwd,
                    reason,
                    None,
                )
                .await?;
            }
            self.approve_elevation(&req.command, &ws, Some(grant.authorization))
                .await?;
            if paths.revalidate()? != req.cwd || req.paths()? != pinned {
                return Err(unavailable());
            }
            Ok((ticket, req))
        };
        // Poll the clock after preparation: a single poll may enter or leave a
        // requester. A timer armed before the park must not expire the request.
        let prepare = async {
            tokio::pin!(prepare);
            let timer = tokio::time::sleep_until(deadline);
            tokio::pin!(timer);
            poll_fn(|cx| {
                let result = prepare.as_mut().poll(cx);
                let Some(wait) = APPROVAL_WAIT.with(Cell::get) else {
                    return Poll::Pending;
                };
                let end = deadline
                    .checked_add(wait)
                    .ok_or_else(|| unsupported("deadline"))?;
                if timer.deadline() != end {
                    timer.as_mut().reset(end);
                }
                let active_start = started + wait;
                if Instant::now() >= end || timer.as_mut().poll(cx).is_ready() {
                    return Poll::Ready(Err(SandboxError::Timeout {
                        elapsed_ms: active_start
                            .elapsed()
                            .as_millis()
                            .try_into()
                            .unwrap_or(u64::MAX),
                        partial_stdout: vec![],
                        partial_stderr: vec![],
                        drain_incomplete: false,
                    }));
                }
                result.map(|result| {
                    result.map(|(ticket, mut req)| {
                        req.deadline = end;
                        (ticket, req, active_start)
                    })
                })
            })
            .await
        };
        let (ticket, req, active_start) = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(SandboxError::ExecutionFailed("third-party sandbox cancelled".into())),
            _ = shutdown.cancelled() => return Err(SandboxError::Disabled),
            result = APPROVAL_WAIT.scope(Cell::new(Some(Default::default())), prepare) => result?,
        };
        let session = req.command.session_id.clone();
        let result = registry
            .execute_owned(
                &ticket,
                req,
                cancel,
                shutdown,
                Some(&provider.community),
                active_start,
            )
            .await;
        let (output, report) = match result {
            Ok(receipt) => (
                Ok(receipt.output),
                format!(
                    "third-party sandbox report: {} execution {}",
                    receipt.adapter_id, receipt.execution_id
                ),
            ),
            Err(error) => {
                let report = format!("third-party sandbox {}: {error}", binding.id);
                let error = match error {
                    CommunityError::Sandbox(error) => error,
                    CommunityError::Rejected(RejectionReason::UnsupportedPolicy) => {
                        unsupported("adapter policy")
                    }
                    CommunityError::Unavailable
                    | CommunityError::Launch
                    | CommunityError::Rejected(
                        RejectionReason::BackendUnavailable | RejectionReason::LaunchFailed,
                    ) => unavailable(),
                    other => SandboxError::ExecutionFailed(other.to_string()),
                };
                (Err(error), report)
            }
        };
        tracing::info!(target:"capability_ledger", session_id=?session, adapter=%binding.id, success=output.is_ok(), %report,"sandbox.execute");
        Ok(ForegroundResult {
            output,
            report: Some(report),
        })
    }
}
