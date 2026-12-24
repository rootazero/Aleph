use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use aleph_browser_provider_ipc::config::{BrowserSystemConfig, SsrfConfig};
use aleph_browser_provider_ipc::{
    AuthorizedProfile, BrowserReceipt, DispatchDisposition, Failure, FailureKind, Operation,
    QaObservation, QaRequest, Reply, Request, TransferId, TransferManifest,
};
use aleph_slot_api::browser::{
    validate_browser_request, ActionTarget, BrowserCapabilities, BrowserContractError,
    BrowserFeature, BrowserManagerContract, BrowserOperation, BrowserReply, BrowserRequest,
};
use tokio::sync::{Mutex, RwLock};

use crate::artifacts::{Artifacts, Stage};
use crate::browser::backend::{get_active_tab, BrowserBackend};
use crate::browser::cdp_backend::CdpBackend;
use crate::browser::error::BrowserError;
use crate::browser::manager::ProfileManager;
use crate::viewers::Viewers;

pub(crate) struct Dispatch {
    settings: RwLock<(u64, BrowserSystemConfig)>,
    pub manager: ProfileManager,
    pub artifacts: Arc<Artifacts>,
    pub viewers: Arc<Viewers>,
    pub(crate) workspace: crate::workspace::Workspace,
    legacy_guards: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    recordings: Mutex<HashMap<String, StagedRecording>>,
}

struct StagedRecording {
    _stage: Stage,
    destination: TransferId,
    path: PathBuf,
}

pub(crate) struct DispatchError {
    pub disposition: DispatchDisposition,
    pub error: Failure,
    native: Option<BrowserError>,
}

type Result<T> = std::result::Result<T, DispatchError>;

impl DispatchError {
    pub fn rejected(kind: FailureKind, error: impl std::fmt::Display) -> Self {
        Self::new(DispatchDisposition::NotDispatched, kind, error)
    }

    fn new(
        disposition: DispatchDisposition,
        kind: FailureKind,
        error: impl std::fmt::Display,
    ) -> Self {
        Self {
            disposition,
            error: Failure::new(kind, error),
            native: None,
        }
    }

    fn artifact(error: std::io::Error) -> Self {
        Self::rejected(FailureKind::Artifact, error)
    }

    fn output(error: std::io::Error) -> Self {
        Self::new(DispatchDisposition::Completed, FailureKind::Artifact, error)
    }
}

impl From<BrowserError> for DispatchError {
    fn from(error: BrowserError) -> Self {
        use DispatchDisposition::{Completed, NotDispatched, OutcomeUnknown};
        let (disposition, kind) = match &error {
            BrowserError::PlaywrightCliNotInstalled => {
                (NotDispatched, FailureKind::PlaywrightCliMissing)
            }
            BrowserError::LaunchFailed {
                stage: "provider-containment",
                ..
            } => (NotDispatched, FailureKind::Browser),
            BrowserError::Timeout(_) | BrowserError::EngineBusy { .. } => {
                (OutcomeUnknown, FailureKind::Timeout)
            }
            BrowserError::ChromeMcpTransport(_) | BrowserError::CdpOutcomeUnknown { .. } => {
                (OutcomeUnknown, FailureKind::Transport)
            }
            _ => (Completed, FailureKind::Browser),
        };
        Self {
            disposition,
            error: Failure::from_browser(kind, &error),
            native: Some(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser::cdp_backend::map_cdp_err;
    use aleph_cdp::{CdpError, CloseReason};
    use aleph_slot_api::browser::Engine;
    use std::time::Duration;

    #[test]
    fn dispatch_distinguishes_cdp_lost_replies_from_protocol_refusal() {
        let method = "Input.dispatchMouseEvent";
        let cases = [
            (
                CdpError::Timeout {
                    method: method.into(),
                    waited: Duration::from_secs(3),
                },
                DispatchDisposition::OutcomeUnknown,
                FailureKind::Timeout,
            ),
            (
                CdpError::Disconnected(CloseReason::PeerClosed),
                DispatchDisposition::OutcomeUnknown,
                FailureKind::Transport,
            ),
            (
                CdpError::Transport("socket write failed".into()),
                DispatchDisposition::OutcomeUnknown,
                FailureKind::Transport,
            ),
            (
                CdpError::Decode("invalid reply".into()),
                DispatchDisposition::OutcomeUnknown,
                FailureKind::Transport,
            ),
            (
                CdpError::Protocol {
                    method: method.into(),
                    code: -32601,
                    message: "unsupported".into(),
                    data: None,
                },
                DispatchDisposition::Completed,
                FailureKind::Browser,
            ),
        ];
        for (source, disposition, kind) in cases {
            let failure = DispatchError::from(map_cdp_err(Engine::Obscura, method, source.clone()));
            assert_eq!(failure.disposition, disposition, "{source}");
            assert_eq!(failure.error.kind, kind, "{source}");
        }
        let missing = DispatchError::from(BrowserError::PlaywrightCliNotInstalled);
        assert_eq!(missing.disposition, DispatchDisposition::NotDispatched);
        assert_eq!(missing.error.kind, FailureKind::PlaywrightCliMissing);
    }
}

fn inline_feature(feature: BrowserFeature) -> bool {
    !matches!(
        feature,
        BrowserFeature::Screenshot
            | BrowserFeature::Pdf
            | BrowserFeature::SaveState
            | BrowserFeature::LoadState
            | BrowserFeature::Upload
            | BrowserFeature::RecordStart
            | BrowserFeature::RecordStop
    )
}

#[async_trait::async_trait]
impl BrowserManagerContract for Dispatch {
    fn capabilities(&self) -> BrowserCapabilities {
        BrowserCapabilities {
            supported: BrowserFeature::ALL
                .iter()
                .copied()
                .filter(|feature| inline_feature(*feature))
                .collect(),
        }
    }

    async fn execute(
        &self,
        request: &BrowserRequest,
    ) -> std::result::Result<BrowserReply, BrowserContractError> {
        validate_browser_request(request)?;
        let feature = request.operation.feature();
        if !inline_feature(feature) {
            return Err(BrowserContractError::Unsupported(feature));
        }
        let backend = self.manager.get_backend(&request.profile)?;
        let _guard = self.legacy_guard(&request.profile, backend.as_ref()).await;
        match self
            .native(
                &request.profile,
                backend.as_ref(),
                request.operation.clone(),
            )
            .await
        {
            Ok(Reply::Executed { value, .. }) => Ok(value),
            Ok(_) => Err(aleph_slot_api::error::AlephError::Validation(
                "unexpected browser reply".into(),
            )
            .into()),
            Err(error) => Err(match error.native {
                Some(native) => native.into(),
                None => aleph_slot_api::error::AlephError::Validation(error.error.detail).into(),
            }),
        }
    }
}

impl Dispatch {
    pub fn new(
        settings: BrowserSystemConfig,
        revision: u64,
        artifacts: Arc<Artifacts>,
        viewers: Arc<Viewers>,
    ) -> Self {
        Self {
            manager: ProfileManager::new(settings.clone()),
            settings: RwLock::new((revision, settings)),
            artifacts,
            viewers,
            workspace: Default::default(),
            legacy_guards: Mutex::new(HashMap::new()),
            recordings: Mutex::new(HashMap::new()),
        }
    }

    pub fn active(&self) -> bool {
        self.viewers.active()
            || self.manager.has_open_tabs()
            || self
                .recordings
                .try_lock()
                .map_or(true, |recordings| !recordings.is_empty())
    }

    async fn profile_key(&self, profile: &AuthorizedProfile) -> Result<String> {
        let settings = self.settings.read().await;
        profile
            .configured_profile(&settings.1)
            .map_err(|error| DispatchError::rejected(FailureKind::Admission, error))?;
        self.manager
            .principal_profile(&profile.name, profile.scope.principal())
            .map_err(|error| DispatchError::rejected(FailureKind::Admission, error))
    }

    async fn legacy_guard(
        &self,
        key: &str,
        backend: &dyn BrowserBackend,
    ) -> Option<tokio::sync::OwnedMutexGuard<()>> {
        if backend.as_any().is::<CdpBackend>() {
            return None;
        }
        let lock = self
            .legacy_guards
            .lock()
            .await
            .entry(key.to_owned())
            .or_default()
            .clone();
        Some(lock.lock_owned().await)
    }

    pub async fn apply_config(&self, revision: u64, ssrf: SsrfConfig) -> Result<Reply> {
        let mut settings = self.settings.write().await;
        if revision <= settings.0 {
            return Err(DispatchError::rejected(
                FailureKind::InvalidRequest,
                "stale browser config revision",
            ));
        }
        self.manager.apply_policy(ssrf.clone());
        settings.0 = revision;
        settings.1.policy = ssrf;
        Ok(Reply::ConfigApplied { revision })
    }

    pub async fn request(&self, request: Request) -> Result<Reply> {
        match request {
            Request::RevokeWorktreePreview { scope, process_id } => self
                .workspace
                .revoke_preview(&self.manager, scope, process_id)
                .await
                .map(|result| Reply::Workspace { result })
                .map_err(Into::into),
            Request::WorktreePreview {
                scope,
                managed,
                manual_group,
                operation,
            } => self
                .workspace
                .execute_preview(&self.manager, scope, managed, manual_group, operation)
                .await
                .map(|result| Reply::Workspace { result })
                .map_err(Into::into),
            Request::Workspace {
                principal,
                operation,
            } => self
                .workspace
                .execute(&self.manager, &principal, operation)
                .await
                .map(|result| Reply::Workspace { result })
                .map_err(Into::into),
            Request::Execute { profile, operation } => {
                let key = self.profile_key(&profile).await?;
                let backend = self.manager.get_backend(&key)?;
                let _guard = self.legacy_guard(&key, backend.as_ref()).await;
                self.manager.record_activity(&key);
                if let Some(tab_id) = operation_tab(&operation) {
                    self.manager.touch_tab(&key, tab_id);
                }
                self.execute(&key, backend.as_ref(), operation).await
            }
            Request::Qa { profile, query } => {
                let key = self.profile_key(&profile).await?;
                let backend = self.manager.get_backend(&key)?;
                let _guard = self.legacy_guard(&key, backend.as_ref()).await;
                let observe = observe_qa(&self.manager, &key, backend.as_ref(), &query);
                let observation = match backend.as_any().downcast_ref::<CdpBackend>() {
                    Some(cdp) => cdp.mutate(query.tab_id.as_deref(), false, observe).await?,
                    None => observe.await?,
                };
                Ok(Reply::QaObserved { observation })
            }
            Request::ListProfiles { scope } => Ok(Reply::Profiles {
                profiles: self.manager.list_profiles_for(scope.principal()),
            }),
            Request::PrepareEngine { profile, requested } => {
                let key = self.profile_key(&profile).await?;
                Ok(Reply::EnginePrepared {
                    engine: self.manager.prepare_engine(&key, requested).await?,
                })
            }
            Request::SwitchEngine {
                profile,
                engine,
                migrate,
            } => {
                let key = self.profile_key(&profile).await?;
                Ok(Reply::EngineSwitched {
                    report: self.manager.switch_engine(&key, engine, migrate).await?,
                })
            }
            Request::ApplyConfig { revision, ssrf } => self.apply_config(revision, ssrf).await,
            Request::BeginTransfer { manifest } => {
                self.artifacts
                    .begin(manifest)
                    .await
                    .map_err(DispatchError::artifact)?;
                Ok(Reply::Acknowledged)
            }
            Request::FinishTransfer { transfer } => {
                self.artifacts
                    .finish(transfer)
                    .await
                    .map_err(DispatchError::artifact)?;
                Ok(Reply::Acknowledged)
            }
            Request::DiscardTransfer { transfer } => {
                self.artifacts.discard(transfer).await;
                Ok(Reply::Acknowledged)
            }
            Request::AttachViewer { viewer } => self
                .viewers
                .attach(viewer)
                .await
                .map(|attachment| Reply::ViewerAttached { attachment }),
            Request::ViewerInput { attachment, input } => self
                .viewers
                .input(&self.manager, attachment, input)
                .await
                .map(|result| Reply::ViewerInput { result }),
            Request::ReleaseViewer { attachment } => self
                .viewers
                .release(
                    attachment,
                    aleph_protocol::browser_live::InterventionEnd::Revoked,
                )
                .await
                .map(|()| Reply::Acknowledged),
            Request::RevokeViewer { attachment, reason } => self
                .viewers
                .release(attachment, reason)
                .await
                .map(|()| Reply::Acknowledged),
            Request::RenderPdf {
                source,
                destination,
                timeout_ms,
            } => {
                let stage = self.artifacts.stage().map_err(DispatchError::artifact)?;
                let html = stage.path("source.html");
                let output = stage.path("rendered.pdf");
                self.artifacts
                    .copy_input(source, &html)
                    .await
                    .map_err(DispatchError::artifact)?;
                let settings = self.settings.read().await.1.clone();
                crate::render::render(&settings, &html, &output, timeout_ms).await?;
                Ok(Reply::Artifact {
                    manifest: self
                        .artifacts
                        .publish(destination, &output)
                        .await
                        .map_err(DispatchError::output)?,
                })
            }
            Request::Cancel { .. } | Request::Shutdown => Err(DispatchError::rejected(
                FailureKind::InvalidRequest,
                "connection control request",
            )),
        }
    }

    async fn execute(
        &self,
        key: &str,
        backend: &dyn BrowserBackend,
        operation: Operation,
    ) -> Result<Reply> {
        let manifest = match operation {
            Operation::Browser { operation } => return self.native(key, backend, operation).await,
            Operation::Screenshot {
                tab_id,
                opts,
                destination,
            } => {
                let stage = self.artifacts.stage().map_err(DispatchError::artifact)?;
                let path = stage.path("page.png");
                check_current_page(&self.manager, backend, &tab_id).await?;
                let output = backend.screenshot(&tab_id, opts).await?;
                check_current_page(&self.manager, backend, &tab_id).await?;
                tokio::fs::write(&path, output.png_bytes)
                    .await
                    .map_err(DispatchError::output)?;
                self.artifacts.publish(destination, &path).await
            }
            Operation::Pdf {
                tab_id,
                destination,
            } => {
                let stage = self.artifacts.stage().map_err(DispatchError::artifact)?;
                let path = stage.path("page.pdf");
                check_current_page(&self.manager, backend, &tab_id).await?;
                backend.pdf(&tab_id, &path).await?;
                check_current_page(&self.manager, backend, &tab_id).await?;
                self.artifacts.publish(destination, &path).await
            }
            Operation::SaveState { destination } => {
                let stage = self.artifacts.stage().map_err(DispatchError::artifact)?;
                let path = stage.path("state.json");
                backend.save_state(&path).await?;
                self.artifacts.publish(destination, &path).await
            }
            Operation::LoadState { source } => {
                let stage = self.artifacts.stage().map_err(DispatchError::artifact)?;
                let path = stage.path("state.json");
                self.artifacts
                    .copy_input(source, &path)
                    .await
                    .map_err(DispatchError::artifact)?;
                return Ok(executed(
                    BrowserReply::LoadState {
                        value: backend.load_state(&path).await?,
                    },
                    None,
                    None,
                ));
            }
            Operation::Upload {
                tab_id,
                target,
                files,
            } => {
                let mut stages = Vec::with_capacity(files.len());
                let mut paths = Vec::with_capacity(files.len());
                for file in files {
                    let stage = self.artifacts.stage().map_err(DispatchError::artifact)?;
                    let path = stage.path(&file.basename);
                    self.artifacts
                        .copy_input(file.transfer, &path)
                        .await
                        .map_err(DispatchError::artifact)?;
                    paths.push(path.to_string_lossy().into_owned());
                    stages.push(stage);
                }
                backend.upload(&tab_id, target, &paths).await?;
                return Ok(executed(BrowserReply::Upload { value: () }, None, None));
            }
            Operation::RecordStart {
                tab_id,
                mut options,
                destination,
            } => {
                let stage = self.artifacts.stage().map_err(DispatchError::artifact)?;
                let path = stage.path(&format!("recording.{}", options.format.extension()));
                options.path = Some(path.clone());
                check_current_page(&self.manager, backend, &tab_id).await?;
                let mut recordings = self.recordings.lock().await;
                let mut value = backend.record_start(&tab_id, options).await?;
                let path = value.path.clone();
                recordings.insert(
                    recording_key(key, &value.recording_id),
                    StagedRecording {
                        _stage: stage,
                        destination,
                        path,
                    },
                );
                value.path = transfer_path(destination);
                return Ok(executed(BrowserReply::RecordStart { value }, None, None));
            }
        }
        .map_err(DispatchError::output)?;
        Ok(Reply::Artifact { manifest })
    }

    async fn check_reference(
        &self,
        key: &str,
        backend: &CdpBackend,
        operation: &BrowserOperation,
    ) -> std::result::Result<(), BrowserError> {
        use crate::browser::page_state::refs::{is_minted_shape, RefId};

        let (tab_id, target) = match operation {
            BrowserOperation::Click { tab_id, target }
            | BrowserOperation::TypeText { tab_id, target, .. }
            | BrowserOperation::Select { tab_id, target, .. }
            | BrowserOperation::Hover { tab_id, target }
            | BrowserOperation::Scroll { tab_id, target, .. } => (tab_id, target),
            _ => return Ok(()),
        };
        let ActionTarget::Ref { ref_id } = target else {
            return Ok(());
        };
        if !is_minted_shape(ref_id) {
            return Ok(());
        }
        let handle = backend.handle().await?;
        let last_url = self.manager.tab_registry().last_url(key, tab_id);
        let tabs = handle.tabs.lock().await;
        let Some(entry) = tabs.entries.get(tab_id) else {
            return Ok(());
        };
        let stale = entry
            .refs
            .resolve(&RefId(ref_id.clone()))
            .err()
            .or_else(|| {
                last_url
                    .filter(|url| url != &entry.url)
                    .map(|_| aleph_slot_api::browser::StaleReason::Navigated)
            });
        match stale {
            Some(reason) => Err(BrowserError::StaleRef {
                ref_id: ref_id.clone(),
                reason,
            }),
            None => Ok(()),
        }
    }

    async fn native(
        &self,
        key: &str,
        backend: &dyn BrowserBackend,
        operation: BrowserOperation,
    ) -> Result<Reply> {
        let cdp = backend.as_any().downcast_ref::<CdpBackend>();
        let observes_effect = matches!(
            &operation,
            BrowserOperation::Click { .. }
                | BrowserOperation::TypeText { .. }
                | BrowserOperation::Fill { .. }
        );
        let guarded = match &operation {
            BrowserOperation::Snapshot { tab_id }
            | BrowserOperation::SnapshotPresented { tab_id, .. }
            | BrowserOperation::Evaluate { tab_id, .. }
            | BrowserOperation::WaitFor { tab_id, .. }
            | BrowserOperation::ConsoleMessages { tab_id }
            | BrowserOperation::NetworkLog { tab_id } => Some(tab_id.clone()),
            _ => None,
        };
        if let Some(tab_id) = &guarded {
            check_current_page(&self.manager, backend, tab_id).await?;
        }
        if let Some(cdp) = cdp {
            self.check_reference(key, cdp, &operation).await?;
        }
        let mut receipt = None;
        let mut artifact = None;
        let value = match operation {
            BrowserOperation::OpenTab { url } => {
                if let Some(cdp) = cdp {
                    let (value, record) = cdp.open_tab_with_record(&url).await?;
                    self.manager.touch_tab(key, &value);
                    receipt = Some(self.viewers.receipt(record)?);
                    BrowserReply::OpenTab { value }
                } else {
                    let value = backend.open_tab(&url).await?;
                    self.manager.touch_tab(key, &value);
                    BrowserReply::OpenTab { value }
                }
            }
            BrowserOperation::Navigate { tab_id, url } => {
                if let Some(cdp) = cdp {
                    receipt = Some(
                        self.viewers
                            .receipt(cdp.navigate_with_record(&tab_id, &url).await?)?,
                    );
                } else {
                    backend.navigate(&tab_id, &url).await?;
                }
                BrowserReply::Navigate { value: () }
            }
            BrowserOperation::History { tab_id, nav } => {
                if let Some(cdp) = cdp {
                    receipt = Some(
                        self.viewers
                            .receipt(cdp.history_with_record(&tab_id, nav).await?)?,
                    );
                } else {
                    backend.history(&tab_id, nav).await?;
                }
                BrowserReply::History { value: () }
            }
            BrowserOperation::RecordStatus { tab_id } => {
                let recordings = self.recordings.lock().await;
                let value = backend.record_status(&tab_id).await?.and_then(|mut value| {
                    let recording = recordings.get(&recording_key(key, &value.recording_id))?;
                    value.path = transfer_path(recording.destination);
                    Some(value)
                });
                BrowserReply::RecordStatus { value }
            }
            BrowserOperation::RecordStop {
                tab_id,
                recording_id,
            } => {
                let mut recordings = self.recordings.lock().await;
                let mut value = backend
                    .record_stop(&tab_id, recording_id.as_deref())
                    .await?;
                let recording = recordings
                    .remove(&recording_key(key, &value.recording_id))
                    .ok_or_else(|| {
                        DispatchError::output(std::io::Error::other(
                            "recording has no staged destination",
                        ))
                    })?;
                drop(recordings);
                value.path = transfer_path(recording.destination);
                if tokio::fs::try_exists(&recording.path)
                    .await
                    .map_err(DispatchError::output)?
                {
                    artifact = Some(
                        self.artifacts
                            .publish(recording.destination, &recording.path)
                            .await
                            .map_err(DispatchError::output)?,
                    );
                }
                BrowserReply::RecordStop { value }
            }
            BrowserOperation::Screenshot { .. }
            | BrowserOperation::Pdf { .. }
            | BrowserOperation::SaveState { .. }
            | BrowserOperation::LoadState { .. }
            | BrowserOperation::Upload { .. }
            | BrowserOperation::RecordStart { .. } => {
                return Err(DispatchError::rejected(
                    FailureKind::InvalidRequest,
                    "browser operation requires a staged artifact",
                ));
            }
            BrowserOperation::LastEffectVerification {} => BrowserReply::LastEffectVerification {
                value: backend.last_effect_verification(),
            },
            BrowserOperation::CloseTab { tab_id } => {
                backend.close_tab(&tab_id).await?;
                self.manager.forget_tab(key, &tab_id);
                BrowserReply::CloseTab { value: () }
            }
            BrowserOperation::ListTabs {} => BrowserReply::ListTabs {
                value: backend.list_tabs().await?,
            },
            BrowserOperation::Click { tab_id, target } => BrowserReply::Click {
                value: backend.click(&tab_id, target).await?,
            },
            BrowserOperation::TypeText {
                tab_id,
                target,
                text,
            } => BrowserReply::TypeText {
                value: backend.type_text(&tab_id, target, &text).await?,
            },
            BrowserOperation::Fill {
                tab_id,
                target,
                value,
            } => BrowserReply::Fill {
                value: backend.fill(&tab_id, target, &value).await?,
            },
            BrowserOperation::Hover { tab_id, target } => BrowserReply::Hover {
                value: backend.hover(&tab_id, target).await?,
            },
            BrowserOperation::Scroll {
                tab_id,
                target,
                direction,
            } => BrowserReply::Scroll {
                value: backend.scroll(&tab_id, target, direction).await?,
            },
            BrowserOperation::Snapshot { tab_id } => BrowserReply::Snapshot {
                value: backend.snapshot(&tab_id).await?,
            },
            BrowserOperation::SnapshotPresented { tab_id, _max_chars } => {
                BrowserReply::SnapshotPresented {
                    value: backend.snapshot_presented(&tab_id, _max_chars).await?,
                }
            }
            BrowserOperation::Evaluate { tab_id, js } => BrowserReply::Evaluate {
                value: backend.evaluate(&tab_id, &js).await?,
            },
            BrowserOperation::Select {
                tab_id,
                target,
                value,
            } => BrowserReply::Select {
                value: backend.select(&tab_id, target, &value).await?,
            },
            BrowserOperation::PressKey { tab_id, key } => BrowserReply::PressKey {
                value: backend.press_key(&tab_id, &key).await?,
            },
            BrowserOperation::Dblclick { tab_id, target } => BrowserReply::Dblclick {
                value: backend.dblclick(&tab_id, target).await?,
            },
            BrowserOperation::WaitFor {
                tab_id,
                condition,
                timeout_ms,
            } => BrowserReply::WaitFor {
                value: backend.wait_for(&tab_id, &condition, timeout_ms).await?,
            },
            BrowserOperation::ConsoleMessages { tab_id } => BrowserReply::ConsoleMessages {
                value: backend.console_messages(&tab_id).await?,
            },
            BrowserOperation::NetworkLog { tab_id } => BrowserReply::NetworkLog {
                value: backend.network_log(&tab_id).await?,
            },
            BrowserOperation::RouteAdd { tab_id, rule } => BrowserReply::RouteAdd {
                value: backend.route_add(&tab_id, rule).await?,
            },
            BrowserOperation::RouteList {} => BrowserReply::RouteList {
                value: backend.route_list().await?,
            },
            BrowserOperation::RouteRemove { rule_id } => BrowserReply::RouteRemove {
                value: backend.route_remove(&rule_id).await?,
            },
            BrowserOperation::RouteClear { tab_id, scope } => BrowserReply::RouteClear {
                value: backend.route_clear(&tab_id, scope).await?,
            },
            BrowserOperation::SwitchTab { tab_id } => BrowserReply::SwitchTab {
                value: backend.switch_tab(&tab_id).await?,
            },
            BrowserOperation::HandleDialog {
                tab_id,
                action,
                prompt_text,
            } => BrowserReply::HandleDialog {
                value: backend
                    .handle_dialog(&tab_id, &action, prompt_text.as_deref())
                    .await?,
            },
            BrowserOperation::Drag { tab_id, from, to } => BrowserReply::Drag {
                value: backend.drag(&tab_id, from, to).await?,
            },
            BrowserOperation::Resize {
                tab_id,
                width,
                height,
            } => BrowserReply::Resize {
                value: backend.resize(&tab_id, width, height).await?,
            },
            BrowserOperation::Emulate { tab_id, opts } => BrowserReply::Emulate {
                value: backend.emulate(&tab_id, &opts).await?,
            },
            BrowserOperation::Cookies { _op } => BrowserReply::Cookies {
                value: backend.cookies(&_op).await?,
            },
            BrowserOperation::FillForm { tab_id, fields } => BrowserReply::FillForm {
                value: backend.fill_form(&tab_id, &fields).await?,
            },
        };
        if let Some(tab_id) = &guarded {
            check_current_page(&self.manager, backend, tab_id).await?;
        }
        // The manager creates a fresh backend per request. Its effect latch
        // cannot contain an observation from another operation.
        let effect = if observes_effect {
            backend.last_effect_verification()
        } else {
            None
        };
        Ok(Reply::Executed {
            value,
            receipt,
            artifact,
            effect,
        })
    }
}

fn executed(
    value: BrowserReply,
    receipt: Option<BrowserReceipt>,
    artifact: Option<TransferManifest>,
) -> Reply {
    Reply::Executed {
        value,
        receipt,
        artifact,
        effect: None,
    }
}

fn recording_key(profile: &str, recording: &str) -> String {
    format!("{profile}/{recording}")
}

fn transfer_path(transfer: TransferId) -> PathBuf {
    PathBuf::from(transfer.0.to_string())
}

async fn observe_qa(
    manager: &ProfileManager,
    profile: &str,
    backend: &dyn BrowserBackend,
    query: &QaRequest,
) -> std::result::Result<QaObservation, BrowserError> {
    use crate::browser::profile::BrowserDriver;
    let tabs = backend.list_tabs().await?;
    let tab_id = match &query.tab_id {
        Some(tab_id) => tab_id.clone(),
        None => crate::browser::tab_registry::active_tab_id(&tabs).ok_or_else(|| {
            BrowserError::ActionFailed("No tabs open. Use browser_open first.".into())
        })?,
    };
    check_page(manager, &tabs, &tab_id).await?;
    manager.touch_tab(profile, &tab_id);
    let (console_before, network_before) = qa_logs(backend, query, &tab_id).await?;
    let mut expected = Vec::with_capacity(query.conditions.len());
    for condition in &query.conditions {
        expected.push(
            backend
                .wait_for(&tab_id, condition, query.timeout_ms)
                .await?,
        );
    }
    if query.console || query.network {
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    }
    check_page(manager, &backend.list_tabs().await?, &tab_id).await?;
    let (console_after, network_after) = qa_logs(backend, query, &tab_id).await?;
    let cdp = backend.as_any().downcast_ref::<CdpBackend>();
    let driver = if cdp.is_some() {
        BrowserDriver::Cdp
    } else if backend
        .as_any()
        .is::<crate::browser::chrome_mcp_backend::ChromeMcpBackend>()
    {
        BrowserDriver::ExistingSession
    } else {
        BrowserDriver::Managed
    };
    Ok(QaObservation {
        tab_id,
        expected,
        console_before,
        console_after,
        network_before,
        network_after,
        driver,
        engine: cdp.map(CdpBackend::engine),
    })
}

fn operation_tab(operation: &Operation) -> Option<&str> {
    use BrowserOperation as Verb;
    match operation {
        Operation::Screenshot { tab_id, .. }
        | Operation::Pdf { tab_id, .. }
        | Operation::Upload { tab_id, .. }
        | Operation::RecordStart { tab_id, .. } => Some(tab_id),
        Operation::Browser { operation } => match operation {
            Verb::Navigate { tab_id, .. }
            | Verb::Click { tab_id, .. }
            | Verb::TypeText { tab_id, .. }
            | Verb::Fill { tab_id, .. }
            | Verb::Hover { tab_id, .. }
            | Verb::Scroll { tab_id, .. }
            | Verb::Snapshot { tab_id }
            | Verb::SnapshotPresented { tab_id, .. }
            | Verb::Evaluate { tab_id, .. }
            | Verb::Select { tab_id, .. }
            | Verb::PressKey { tab_id, .. }
            | Verb::History { tab_id, .. }
            | Verb::Dblclick { tab_id, .. }
            | Verb::WaitFor { tab_id, .. }
            | Verb::ConsoleMessages { tab_id }
            | Verb::NetworkLog { tab_id }
            | Verb::RouteAdd { tab_id, .. }
            | Verb::RouteClear { tab_id, .. }
            | Verb::RecordStop { tab_id, .. }
            | Verb::RecordStatus { tab_id }
            | Verb::SwitchTab { tab_id }
            | Verb::HandleDialog { tab_id, .. }
            | Verb::Drag { tab_id, .. }
            | Verb::Resize { tab_id, .. }
            | Verb::Emulate { tab_id, .. }
            | Verb::FillForm { tab_id, .. } => Some(tab_id),
            _ => None,
        },
        _ => None,
    }
}

async fn check_current_page(
    manager: &ProfileManager,
    backend: &dyn BrowserBackend,
    tab_id: &str,
) -> std::result::Result<(), BrowserError> {
    check_page(manager, &backend.list_tabs().await?, tab_id).await
}

async fn check_page(
    manager: &ProfileManager,
    tabs: &[aleph_slot_api::browser::TabLine],
    tab_id: &str,
) -> std::result::Result<(), BrowserError> {
    if let Some(url) = crate::browser::tab_registry::tab_url_for(tabs, tab_id) {
        if url.starts_with("http://") || url.starts_with("https://") {
            manager.check_url(&url).await.map_err(|error| BrowserError::NavigationFailed(format!(
                "current page blocked by SSRF policy ({error}); navigate to an allowed URL before reading page content"
            )))?;
        }
    }
    Ok(())
}

async fn qa_logs(
    backend: &dyn BrowserBackend,
    query: &QaRequest,
    tab_id: &str,
) -> std::result::Result<(Option<String>, Option<String>), BrowserError> {
    let console = if query.console {
        Some(backend.console_messages(tab_id).await?)
    } else {
        None
    };
    let network = if query.network {
        Some(backend.network_log(tab_id).await?)
    } else {
        None
    };
    Ok((console, network))
}
