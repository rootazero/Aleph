//! The Core side of browser operation dispatch. Profile authorization and file
//! destinations remain in Core; the provider receives typed operations and bytes.

use std::path::Path;

use aleph_browser_provider_ipc::{
    AuthorizedProfile, BrowserReceipt, DispatchDisposition, Failure, FailureKind, Operation, Reply,
    Request, StagedUpload, TransferId, TransferManifest,
};
use aleph_slot_api::browser::{
    BrowserError, BrowserFailureClass, BrowserOperation, BrowserReply, EffectVerification,
};
use tokio::sync::OnceCell;

use crate::gateway::browser_provider::{
    BrowserProviderArtifact, BrowserProviderError, BrowserProviderLease, BrowserProviderRuntime,
};

/// Calls made during one tool invocation use the same provider generation. A
/// closed or replaced generation never causes an earlier operation to replay.
pub(crate) struct BrowserProviderCall {
    runtime: BrowserProviderRuntime,
    profile: AuthorizedProfile,
    lease: OnceCell<BrowserProviderLease>,
}

impl BrowserProviderCall {
    pub(crate) fn new(runtime: BrowserProviderRuntime, profile: AuthorizedProfile) -> Self {
        Self {
            runtime,
            profile,
            lease: OnceCell::new(),
        }
    }

    pub(crate) async fn lease(&self) -> Result<&BrowserProviderLease, BrowserError> {
        self.lease
            .get_or_try_init(|| self.runtime.ensure_ready())
            .await
            .map_err(provider_error)
    }

    pub(crate) async fn request(&self, request: Request) -> Result<Reply, BrowserError> {
        let lease = self.lease().await?;
        let recover_missing_cli = matches!(
            &request,
            Request::Execute {
                operation: Operation::Browser {
                    operation: BrowserOperation::OpenTab { .. }
                },
                ..
            } | Request::RenderPdf { .. }
        ) && self
            .runtime
            .desired()
            .settings
            .playwright_cli
            .binary_path
            .is_none();
        let retry = recover_missing_cli.then(|| request.clone());
        let mut reply = self
            .runtime
            .execute(lease, request)
            .await
            .map_err(provider_error)?;
        if let Some(retry) = retry {
            if matches!(
                &reply,
                Reply::Failed {
                    disposition: DispatchDisposition::NotDispatched,
                    error: Failure {
                        kind: FailureKind::PlaywrightCliMissing,
                        ..
                    },
                }
            ) {
                provision_playwright_cli().await?;
                reply = self
                    .runtime
                    .execute(lease, retry)
                    .await
                    .map_err(provider_error)?;
            }
        }
        match reply {
            Reply::Failed { disposition, error } => Err(execution_failure(disposition, error)),
            reply => Ok(reply),
        }
    }

    pub(crate) async fn operation(&self, operation: Operation) -> Result<Reply, BrowserError> {
        self.request(Request::Execute {
            profile: self.profile.clone(),
            operation,
        })
        .await
    }

    pub(crate) async fn observe_qa(
        &self,
        query: aleph_browser_provider_ipc::QaRequest,
    ) -> Result<aleph_browser_provider_ipc::QaObservation, BrowserError> {
        let condition_count = query.conditions.len();
        let console = query.console;
        let network = query.network;
        let tab_id = query.tab_id.clone();
        let reply = self
            .request(Request::Qa {
                profile: self.profile.clone(),
                query,
            })
            .await?;
        match reply {
            Reply::QaObserved { observation }
                if observation.expected.len() == condition_count
                    && observation.console_before.is_some() == console
                    && observation.console_after.is_some() == console
                    && observation.network_before.is_some() == network
                    && observation.network_after.is_some() == network
                    && tab_id.as_ref().is_none_or(|id| *id == observation.tab_id) =>
            {
                Ok(observation)
            }
            _ => Err(self.unexpected_reply()),
        }
    }

    pub(crate) async fn native(
        &self,
        operation: BrowserOperation,
    ) -> Result<BrowserExecution, BrowserError> {
        let feature = operation.feature();
        match self.operation(Operation::Browser { operation }).await? {
            Reply::Executed {
                value,
                receipt,
                artifact,
                effect,
            } if value.feature() == feature => Ok(BrowserExecution {
                value,
                receipt,
                artifact,
                effect,
            }),
            _ => Err(self.unexpected_reply()),
        }
    }

    pub(crate) async fn reserve_artifact(&self) -> Result<BrowserProviderArtifact, BrowserError> {
        let lease = self.lease().await?;
        self.runtime.reserve_artifact(lease).map_err(provider_error)
    }

    pub(crate) async fn output(
        &self,
        operation: Operation,
        artifact: BrowserProviderArtifact,
    ) -> Result<Vec<u8>, BrowserError> {
        match self.operation(operation).await? {
            Reply::Artifact { manifest } => {
                artifact.receive(manifest).await.map_err(provider_error)
            }
            _ => Err(self.unexpected_reply()),
        }
    }

    pub(crate) async fn stage(&self, path: &Path) -> Result<StagedInput, BrowserError> {
        let mut file = tokio::fs::File::open(path).await?;
        let lease = self.lease().await?;
        let id = self
            .runtime
            .stage_file(lease, &mut file)
            .await
            .map_err(provider_error)?;
        Ok(StagedInput {
            runtime: self.runtime.clone(),
            lease: lease.clone(),
            id,
        })
    }

    pub(super) async fn output_to_file(
        &self,
        operation: Operation,
        artifact: BrowserProviderArtifact,
        path: &Path,
    ) -> Result<(), BrowserError> {
        match self.operation(operation).await? {
            Reply::Artifact { manifest } => receive_to_file(artifact, manifest, path).await,
            _ => Err(self.unexpected_reply()),
        }
    }

    pub(crate) async fn stage_bytes(&self, bytes: &[u8]) -> Result<StagedInput, BrowserError> {
        let lease = self.lease().await?;
        let id = self
            .runtime
            .stage(lease, bytes)
            .await
            .map_err(provider_error)?;
        Ok(StagedInput {
            runtime: self.runtime.clone(),
            lease: lease.clone(),
            id,
        })
    }

    pub(crate) async fn load_state(&self, path: &Path) -> Result<(), BrowserError> {
        let source = self.stage(path).await?;
        match self
            .operation(Operation::LoadState { source: source.id })
            .await?
        {
            Reply::Executed {
                value: BrowserReply::LoadState { value: () },
                ..
            } => Ok(()),
            _ => Err(self.unexpected_reply()),
        }
    }

    pub(crate) async fn upload(
        &self,
        tab_id: &str,
        target: Option<aleph_slot_api::browser::ActionTarget>,
        paths: &[String],
    ) -> Result<(), BrowserError> {
        let mut files = Vec::with_capacity(paths.len());
        let mut staged_inputs = Vec::with_capacity(paths.len());
        for path in paths {
            let path = Path::new(path);
            let basename = path
                .file_name()
                .and_then(|name| name.to_str())
                .ok_or_else(|| {
                    BrowserError::ActionFailed("browser upload requires a UTF-8 file name".into())
                })?;
            let staged = self.stage(path).await?;
            files.push(StagedUpload {
                transfer: staged.id,
                basename: basename.into(),
            });
            staged_inputs.push(staged);
        }
        match self
            .operation(Operation::Upload {
                tab_id: tab_id.into(),
                target,
                files,
            })
            .await?
        {
            Reply::Executed {
                value: BrowserReply::Upload { value: () },
                ..
            } => Ok(()),
            _ => Err(self.unexpected_reply()),
        }
    }

    pub(crate) fn unexpected_reply(&self) -> BrowserError {
        if let Some(lease) = self.lease.get() {
            self.runtime.fence(lease);
        }
        BrowserError::ProviderOutcomeUnknown
    }
}

async fn provision_playwright_cli() -> Result<(), BrowserError> {
    use crate::runtimes::{ensure_capability, get_runtimes_dir, CapabilityLedger};
    let ledger_path = get_runtimes_dir()
        .map_err(|error| BrowserError::PlaywrightCliError(error.to_string()))?
        .join("ledger.json");
    let ledger = tokio::task::spawn_blocking(move || CapabilityLedger::load_or_create(ledger_path))
        .await
        .map_err(|error| {
            BrowserError::PlaywrightCliError(format!("load capability ledger: {error}"))
        })?;
    let ledger = std::sync::Arc::new(tokio::sync::RwLock::new(ledger));
    tokio::time::timeout(
        std::time::Duration::from_secs(300),
        ensure_capability("playwright-cli", &ledger),
    )
    .await
    .map_err(|_| {
        BrowserError::PlaywrightCliError("playwright-cli install timed out after 300s".into())
    })?
    .map_err(|error| BrowserError::PlaywrightCliError(format!("ensure playwright-cli: {error}")))?;
    Ok(())
}

pub(crate) async fn receive_to_file(
    artifact: BrowserProviderArtifact,
    manifest: TransferManifest,
    path: &Path,
) -> Result<(), BrowserError> {
    let parent = path.parent().ok_or_else(|| {
        BrowserError::ActionFailed("browser artifact destination has no parent directory".into())
    })?;
    let staged = tempfile::NamedTempFile::new_in(parent)?;
    let mut sink = tokio::fs::File::from_std(staged.as_file().try_clone()?);
    artifact
        .receive_into(manifest, &mut sink)
        .await
        .map_err(provider_error)?;
    tokio::io::AsyncWriteExt::flush(&mut sink).await?;
    drop(sink);
    crate::utils::atomic_write::publish_staged_file(path, staged, ())
        .await
        .map_err(|error| BrowserError::ActionFailed(error.to_string()))
}

pub(super) struct BrowserExecution {
    pub value: BrowserReply,
    pub receipt: Option<BrowserReceipt>,
    pub artifact: Option<TransferManifest>,
    pub effect: Option<EffectVerification>,
}

pub(crate) struct StagedInput {
    runtime: BrowserProviderRuntime,
    lease: BrowserProviderLease,
    pub id: TransferId,
}

impl Drop for StagedInput {
    fn drop(&mut self) {
        let Ok(executor) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let runtime = self.runtime.clone();
        let lease = self.lease.clone();
        let transfer = self.id;
        executor.spawn(async move {
            let _ = runtime
                .execute(&lease, Request::DiscardTransfer { transfer })
                .await;
        });
    }
}

pub(super) fn execution_failure(disposition: DispatchDisposition, error: Failure) -> BrowserError {
    match disposition {
        DispatchDisposition::OutcomeUnknown => BrowserError::ProviderOutcomeUnknown,
        _ => BrowserError::ProviderFailure {
            class: error.browser_class.unwrap_or(BrowserFailureClass::Unknown),
            detail: error.detail,
        },
    }
}

pub(crate) fn provider_error(error: BrowserProviderError) -> BrowserError {
    match error {
        BrowserProviderError::OutcomeUnknown => BrowserError::ProviderOutcomeUnknown,
        _ => BrowserError::ActionFailed(error.to_string()),
    }
}
