//! Core adapter for the native browser tool vocabulary. Each instance pins one
//! invocation to one provider generation.

use std::{
    collections::HashMap,
    num::NonZeroU64,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, Weak},
};

use aleph_browser_provider_ipc::{AuthorizedProfile, BrowserReceipt, Operation, Reply, TransferId};
use aleph_slot_api::browser::{
    ActionTarget, BrowserError, BrowserOperation, BrowserReply, CookieOp, EffectVerification,
    EmulateOptions, HistoryNav, NewRouteRule, PresentedSnapshot, RecordStartOptions,
    RecordingFormat, RecordingReceipt, RecordingStatus, RouteRuleInfo, RouteScope, ScreenshotOpts,
    ScreenshotOutput, ScrollDirection, SnapshotOutput, TabId, TabLine, WaitCondition,
};
use async_trait::async_trait;

use crate::gateway::browser_provider::{BrowserProviderArtifact, BrowserProviderRuntime};

use super::{
    artifact_paths::{default_recording_path, uniquify},
    backend::BrowserBackend,
    profile::principal_profile_key,
    provider_call::{provider_error, BrowserProviderCall},
};

#[derive(Default)]
pub(crate) struct RecordingDestinations {
    entries: Mutex<HashMap<(u64, TransferId), RecordingDestination>>,
}

struct RecordingDestination {
    profile: AuthorizedProfile,
    path: PathBuf,
    spool: tempfile::NamedTempFile,
    artifact: BrowserProviderArtifact,
}

pub(crate) struct RemoteBrowserBackend {
    call: BrowserProviderCall,
    runtime: BrowserProviderRuntime,
    profile: AuthorizedProfile,
    recordings: Arc<RecordingDestinations>,
    effect: Mutex<Option<EffectVerification>>,
}

impl RemoteBrowserBackend {
    pub(crate) fn new(
        runtime: BrowserProviderRuntime,
        profile: AuthorizedProfile,
        recordings: Arc<RecordingDestinations>,
    ) -> Self {
        Self {
            call: BrowserProviderCall::new(runtime.clone(), profile.clone()),
            runtime,
            profile,
            recordings,
            effect: Mutex::new(None),
        }
    }

    pub(crate) async fn observe_qa(
        &self,
        query: aleph_browser_provider_ipc::QaRequest,
    ) -> Result<aleph_browser_provider_ipc::QaObservation, BrowserError> {
        self.call.observe_qa(query).await
    }

    pub(crate) async fn prepare_engine(
        &self,
        requested: Option<aleph_slot_api::browser::Engine>,
    ) -> Result<Option<aleph_slot_api::browser::Engine>, BrowserError> {
        let request = aleph_browser_provider_ipc::Request::PrepareEngine {
            profile: self.profile.clone(),
            requested,
        };
        match self.call.request(request).await? {
            Reply::EnginePrepared { engine } => Ok(engine),
            _ => Err(self.call.unexpected_reply()),
        }
    }

    pub(crate) async fn provider_lease(
        &self,
    ) -> Result<crate::gateway::browser_provider::BrowserProviderLease, BrowserError> {
        Ok(self.call.lease().await?.clone())
    }

    pub(crate) async fn demand(
        &self,
    ) -> Result<crate::gateway::browser_provider::BrowserProviderDemand, BrowserError> {
        let lease = self.call.lease().await?;
        self.runtime
            .hold(lease)
            .map_err(super::provider_call::provider_error)
    }

    pub(crate) async fn execute_with_receipt(
        &self,
        operation: BrowserOperation,
    ) -> Result<(BrowserReply, Option<BrowserReceipt>), BrowserError> {
        let result = self.call.native(operation).await?;
        if result.artifact.is_some() {
            return Err(self.call.unexpected_reply());
        }
        Ok((result.value, result.receipt))
    }

    async fn effectful(&self, operation: BrowserOperation) -> Result<(), BrowserError> {
        *self.effect.lock().unwrap_or_else(|err| err.into_inner()) = None;
        let result = self.call.native(operation).await?;
        if result.artifact.is_some() || result.receipt.is_some() {
            return Err(self.call.unexpected_reply());
        }
        *self.effect.lock().unwrap_or_else(|err| err.into_inner()) = result.effect;
        Ok(())
    }

    fn recording_path(
        &self,
        tab_id: &str,
        options: &mut RecordStartOptions,
    ) -> Result<PathBuf, BrowserError> {
        if let Some(path) = options.path.take() {
            let extension = path
                .extension()
                .and_then(|ext| ext.to_str())
                .map(str::to_ascii_lowercase);
            options.format = match extension.as_deref() {
                Some("webm") => RecordingFormat::Webm,
                Some("mp4") => RecordingFormat::Mp4,
                _ => {
                    return Err(BrowserError::ActionFailed(
                        "browser recording requires a .webm or .mp4 destination".into(),
                    ))
                }
            };
            use crate::builtin_tools::file_ops::{check_and_resolve_path, get_denied_paths};
            return check_and_resolve_path(&path, &get_denied_paths(), None)
                .map_err(|error| BrowserError::ActionFailed(error.to_string()));
        }
        let key = principal_profile_key(&self.profile.name, self.profile.scope.principal());
        let path = default_recording_path(&key, tab_id, options.format.extension());
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        Ok(uniquify(path))
    }

    async fn recording_key(&self, path: &Path) -> Result<(u64, TransferId), BrowserError> {
        let id = path
            .to_str()
            .and_then(|id| id.parse::<NonZeroU64>().ok())
            .ok_or_else(|| self.call.unexpected_reply())?;
        Ok((self.call.lease().await?.generation(), TransferId(id)))
    }

    fn release_recordings_on_stop(&self, generation: u64) {
        let recordings = Arc::downgrade(&self.recordings);
        let mut lifecycle = self.runtime.subscribe();
        tokio::spawn(async move {
            let _ = lifecycle
                .wait_for(|state| state.generation != generation || !state.accepting)
                .await;
            if let Some(recordings) = Weak::upgrade(&recordings) {
                recordings
                    .entries
                    .lock()
                    .unwrap_or_else(|err| err.into_inner())
                    .retain(|(owner, _), _| *owner != generation);
            }
        });
    }
}

// The trait remains the tools' local API. Each mapping below names the slot
// operation it implements and Rust checks the returned type against the trait.
macro_rules! implement_browser_backend {
    (
        $( $method:ident($($arg:ident: $ty:ty),*) -> $out:ty => $variant:ident { $($wire:tt)* }; )+
        @specials { $($special:tt)* }
    ) => {
        #[async_trait]
        impl BrowserBackend for RemoteBrowserBackend {
            $(
                async fn $method(&self, $($arg: $ty),*) -> Result<$out, BrowserError> {
                    let result = self.call.native(BrowserOperation::$variant { $($wire)* }).await?;
                    match result.value {
                        BrowserReply::$variant { value } if result.artifact.is_none() => Ok(value),
                        _ => Err(self.call.unexpected_reply()),
                    }
                }
            )+
            $($special)*
        }
    };
}

implement_browser_backend! {
    open_tab(url: &str) -> TabId => OpenTab { url: url.into() };
    close_tab(tab_id: &str) -> () => CloseTab { tab_id: tab_id.into() };
    list_tabs() -> Vec<TabLine> => ListTabs {};
    navigate(tab_id: &str, url: &str) -> () => Navigate { tab_id: tab_id.into(), url: url.into() };
    hover(tab_id: &str, target: ActionTarget) -> () => Hover { tab_id: tab_id.into(), target };
    scroll(tab_id: &str, target: ActionTarget, direction: ScrollDirection) -> () => Scroll {
        tab_id: tab_id.into(), target, direction
    };
    snapshot(tab_id: &str) -> SnapshotOutput => Snapshot { tab_id: tab_id.into() };
    snapshot_presented(tab_id: &str, max_chars: usize) -> PresentedSnapshot => SnapshotPresented {
        tab_id: tab_id.into(), _max_chars: max_chars
    };
    evaluate(tab_id: &str, js: &str) -> String => Evaluate { tab_id: tab_id.into(), js: js.into() };
    select(tab_id: &str, target: ActionTarget, value: &str) -> () => Select {
        tab_id: tab_id.into(), target, value: value.into()
    };
    press_key(tab_id: &str, key: &str) -> () => PressKey { tab_id: tab_id.into(), key: key.into() };
    history(tab_id: &str, nav: HistoryNav) -> () => History { tab_id: tab_id.into(), nav };
    dblclick(tab_id: &str, target: ActionTarget) -> () => Dblclick { tab_id: tab_id.into(), target };
    wait_for(tab_id: &str, condition: &WaitCondition, timeout_ms: u64) -> bool => WaitFor {
        tab_id: tab_id.into(), condition: condition.clone(), timeout_ms
    };
    console_messages(tab_id: &str) -> String => ConsoleMessages { tab_id: tab_id.into() };
    network_log(tab_id: &str) -> String => NetworkLog { tab_id: tab_id.into() };
    route_add(tab_id: &str, rule: NewRouteRule) -> RouteRuleInfo => RouteAdd {
        tab_id: tab_id.into(), rule
    };
    route_list() -> Vec<RouteRuleInfo> => RouteList {};
    route_remove(rule_id: &str) -> RouteRuleInfo => RouteRemove { rule_id: rule_id.into() };
    route_clear(tab_id: &str, scope: RouteScope) -> usize => RouteClear { tab_id: tab_id.into(), scope };
    switch_tab(tab_id: &str) -> () => SwitchTab { tab_id: tab_id.into() };
    handle_dialog(tab_id: &str, action: &str, prompt_text: Option<&str>) -> () => HandleDialog {
        tab_id: tab_id.into(), action: action.into(), prompt_text: prompt_text.map(str::to_owned)
    };
    drag(tab_id: &str, from: ActionTarget, to: ActionTarget) -> () => Drag {
        tab_id: tab_id.into(), from, to
    };
    resize(tab_id: &str, width: u32, height: u32) -> () => Resize {
        tab_id: tab_id.into(), width, height
    };
    emulate(tab_id: &str, opts: &EmulateOptions) -> () => Emulate { tab_id: tab_id.into(), opts: opts.clone() };
    cookies(op: &CookieOp) -> String => Cookies { _op: op.clone() };
    fill_form(tab_id: &str, fields: &[(ActionTarget, String)]) -> usize => FillForm {
        tab_id: tab_id.into(), fields: fields.to_vec()
    };

    @specials {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        async fn click(&self, tab_id: &str, target: ActionTarget) -> Result<(), BrowserError> {
            self.effectful(BrowserOperation::Click { tab_id: tab_id.into(), target }).await
        }

        async fn type_text(&self, tab_id: &str, target: ActionTarget, text: &str) -> Result<(), BrowserError> {
            self.effectful(BrowserOperation::TypeText {
                tab_id: tab_id.into(), target, text: text.into(),
            }).await
        }

        async fn fill(&self, tab_id: &str, target: ActionTarget, value: &str) -> Result<(), BrowserError> {
            self.effectful(BrowserOperation::Fill {
                tab_id: tab_id.into(), target, value: value.into(),
            }).await
        }

        fn last_effect_verification(&self) -> Option<EffectVerification> {
            self.effect.lock().unwrap_or_else(|err| err.into_inner()).clone()
        }

        async fn screenshot(&self, tab_id: &str, opts: ScreenshotOpts) -> Result<ScreenshotOutput, BrowserError> {
            let artifact = self.call.reserve_artifact().await?;
            let operation = Operation::Screenshot { tab_id: tab_id.into(), opts, destination: artifact.id() };
            let png_bytes = self.call.output(operation, artifact).await?;
            Ok(ScreenshotOutput { png_bytes })
        }

        async fn pdf(&self, tab_id: &str, path: &Path) -> Result<(), BrowserError> {
            let artifact = self.call.reserve_artifact().await?;
            let operation = Operation::Pdf { tab_id: tab_id.into(), destination: artifact.id() };
            self.call.output_to_file(operation, artifact, path).await
        }

        async fn save_state(&self, path: &Path) -> Result<(), BrowserError> {
            let artifact = self.call.reserve_artifact().await?;
            let operation = Operation::SaveState { destination: artifact.id() };
            self.call.output_to_file(operation, artifact, path).await
        }

        async fn load_state(&self, path: &Path) -> Result<(), BrowserError> {
            self.call.load_state(path).await
        }

        async fn upload(&self, tab_id: &str, target: Option<ActionTarget>, paths: &[String]) -> Result<(), BrowserError> {
            self.call.upload(tab_id, target, paths).await
        }

        async fn record_start(&self, tab_id: &str, mut options: RecordStartOptions) -> Result<RecordingStatus, BrowserError> {
            let path = self.recording_path(tab_id, &mut options)?;
            let parent = path.parent().ok_or_else(|| BrowserError::ActionFailed(
                "browser recording destination has no parent directory".into(),
            ))?;
            if path.try_exists()? {
                return Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists,
                    format!("browser recording path already exists: {}", path.display())).into());
            }
            let spool = tempfile::NamedTempFile::new_in(parent)?;
            let generation = self.call.lease().await?.generation();
            let artifact = self.call.reserve_artifact().await?;
            let destination = artifact.id();
            let reply = self.call.operation(Operation::RecordStart {
                tab_id: tab_id.into(), options, destination,
            }).await?;
            let Reply::Executed { value: BrowserReply::RecordStart { mut value }, .. } = reply else {
                return Err(self.call.unexpected_reply());
            };
            let key = self.recording_key(&value.path).await?;
            if key != (generation, destination) {
                return Err(self.call.unexpected_reply());
            }
            value.path = path.clone();
            let watch = {
                let mut entries = self.recordings.entries.lock().unwrap_or_else(|err| err.into_inner());
                let first = !entries.keys().any(|(owner, _)| *owner == generation);
                entries.insert(key, RecordingDestination { profile: self.profile.clone(), path, spool, artifact });
                first
            };
            if watch {
                self.release_recordings_on_stop(generation);
            }
            Ok(value)
        }

        async fn record_stop(&self, tab_id: &str, recording_id: Option<&str>) -> Result<RecordingReceipt, BrowserError> {
            let result = self.call.native(BrowserOperation::RecordStop {
                tab_id: tab_id.into(), recording_id: recording_id.map(str::to_owned),
            }).await?;
            let BrowserReply::RecordStop { mut value } = result.value else {
                return Err(self.call.unexpected_reply());
            };
            let key = self.recording_key(&value.path).await?;
            let destination = {
                let mut entries = self.recordings.entries.lock().unwrap_or_else(|err| err.into_inner());
                if !entries.get(&key).is_some_and(|entry| entry.profile == self.profile) {
                    return Err(self.call.unexpected_reply());
                }
                entries.remove(&key).ok_or_else(|| self.call.unexpected_reply())?
            };
            if let Some(manifest) = result.artifact {
                if manifest.len != value.size_bytes {
                    return Err(self.call.unexpected_reply());
                }
                let mut sink = tokio::fs::File::from_std(destination.spool.as_file().try_clone()?);
                destination.artifact.receive_into(manifest, &mut sink).await.map_err(provider_error)?;
                tokio::io::AsyncWriteExt::flush(&mut sink).await?;
                sink.sync_all().await?;
                drop(sink);
                let path = destination.path.clone();
                tokio::task::spawn_blocking(move || -> std::io::Result<()> {
                    destination.spool.persist_noclobber(path).map_err(|error| error.error)?;
                    Ok(())
                }).await.map_err(|error| BrowserError::ActionFailed(error.to_string()))??;
            } else if value.complete || value.size_bytes != 0 {
                return Err(self.call.unexpected_reply());
            }
            value.path = destination.path;
            Ok(value)
        }

        async fn record_status(&self, tab_id: &str) -> Result<Option<RecordingStatus>, BrowserError> {
            let result = self.call.native(BrowserOperation::RecordStatus { tab_id: tab_id.into() }).await?;
            let BrowserReply::RecordStatus { value } = result.value else {
                return Err(self.call.unexpected_reply());
            };
            let Some(mut status) = value else { return Ok(None); };
            let key = self.recording_key(&status.path).await?;
            let entries = self.recordings.entries.lock().unwrap_or_else(|err| err.into_inner());
            let destination = entries.get(&key).filter(|entry| entry.profile == self.profile)
                .ok_or_else(|| self.call.unexpected_reply())?;
            status.path = destination.path.clone();
            Ok(Some(status))
        }
    }
}
