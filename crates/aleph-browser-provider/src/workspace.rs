//! Owner-scoped desktop tabs. Agent profiles and viewer grants have their own entry points.

use std::collections::HashMap;
use std::io::Cursor;
use std::sync::{Arc, Mutex};

use aleph_cdp::methods::page;
use aleph_protocol::browser_live::{HumanInputEvent, ViewportCssPx};
use aleph_protocol::browser_workspace::{
    TabCommand, WorkspaceFrame, WorkspaceReply, WorkspaceRequest, WorkspaceTab,
};
use base64::prelude::{Engine as _, BASE64_STANDARD};
use image::{codecs::jpeg::JpegDecoder, ImageDecoder};
use tokio::sync::Mutex as OperationGate;
use uuid::Uuid;

use crate::browser::backend::BrowserBackend;
use crate::browser::cdp_backend::{map_cdp_err, CdpBackend};
use crate::browser::engine::Engine;
use crate::browser::error::BrowserError;
use crate::browser::manager::ProfileManager;
use crate::browser::types::{HistoryNav, ScreenshotOpts};

const VIEWPORT: ViewportCssPx = ViewportCssPx {
    width: 1024,
    height: 640,
};
const MAX_FRAME_BYTES: usize = 1_000_000;
// Multiples of three keep unpadded JPEG chunks concatenable and below the IPC string limit.
const FRAME_CHUNK_BYTES: usize = 48 * 1024;
const MAX_TABS: usize = 16;

#[derive(Default)]
pub(crate) struct Workspace {
    tabs: Mutex<HashMap<Uuid, Arc<Tab>>>,
    stopped: std::sync::atomic::AtomicBool,
}

struct Tab {
    principal: String,
    operation: OperationGate<()>,
    state: Mutex<Option<Binding>>,
}

#[derive(Clone)]
struct Binding {
    target: String,
    engine: Engine,
    generation: u64,
    entry_url: String,
    url: String,
    reopen_epoch: Option<u64>,
    warning: Option<String>,
}

impl Binding {
    fn summary(&self, id: Uuid) -> WorkspaceTab {
        WorkspaceTab {
            id,
            generation: self.generation,
            engine: self.engine.as_str().into(),
            url: self.url.clone(),
            warning: self.warning.clone(),
        }
    }
}

impl Workspace {
    pub(crate) fn owns_target(&self, profile: &str, target: &str) -> bool {
        self.tabs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .any(|tab| {
                tab.state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .as_ref()
                    .is_some_and(|binding| {
                        binding.target == target
                            && ProfileManager::workspace_profile(&tab.principal, binding.engine).0
                                == profile
                    })
            })
    }

    pub(crate) fn stop(&self) {
        self.stopped
            .store(true, std::sync::atomic::Ordering::Release);
    }

    fn ensure_running(&self) -> Result<(), BrowserError> {
        if self.stopped.load(std::sync::atomic::Ordering::Acquire) {
            return Err(BrowserError::ActionFailed(
                "desktop browser is stopping".into(),
            ));
        }
        Ok(())
    }

    pub(crate) async fn execute(
        &self,
        manager: &ProfileManager,
        principal: &str,
        operation: WorkspaceRequest,
    ) -> Result<WorkspaceReply, BrowserError> {
        self.ensure_running()?;
        match operation {
            WorkspaceRequest::List => {
                let tabs = self.tabs.lock().unwrap_or_else(|e| e.into_inner());
                let mut visible = tabs
                    .iter()
                    .filter(|(_, tab)| tab.principal == principal)
                    .filter_map(|(&id, tab)| {
                        tab.state
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .as_ref()
                            .map(|binding| binding.summary(id))
                    })
                    .collect::<Vec<_>>();
                visible.sort_by_key(|tab| tab.id);
                Ok(WorkspaceReply::Tabs { tabs: visible })
            }
            WorkspaceRequest::Open { url } => self.open(manager, principal, &url).await,
            WorkspaceRequest::Tab {
                tab,
                generation,
                command,
            } => {
                self.command(manager, principal, tab, generation, command)
                    .await
            }
        }
    }

    async fn open(
        &self,
        manager: &ProfileManager,
        principal: &str,
        url: &str,
    ) -> Result<WorkspaceReply, BrowserError> {
        let url = checked_url(manager, url).await?;
        let id = Uuid::new_v4();
        let tab = Arc::new(Tab {
            principal: principal.into(),
            operation: OperationGate::new(()),
            state: Mutex::new(None),
        });
        {
            let mut tabs = self.tabs.lock().unwrap_or_else(|e| e.into_inner());
            if tabs
                .values()
                .filter(|tab| tab.principal == principal)
                .count()
                >= MAX_TABS
            {
                return Err(BrowserError::ActionFailed(
                    "desktop tab limit reached".into(),
                ));
            }
            tabs.insert(id, tab.clone());
        }
        let prepare = async {
            let backend = manager.workspace_backend(principal, Engine::Obscura)?;
            let target = create_target(&backend).await?;
            let mut binding = Binding {
                target,
                engine: Engine::Obscura,
                generation: 1,
                entry_url: url.clone(),
                url: url.clone(),
                reopen_epoch: None,
                warning: None,
            };
            navigate(&backend, &mut binding, url).await;
            if let Err(error) = self.ensure_running() {
                retire(&backend, &binding.target).await;
                return Err(error);
            }
            let result = WorkspaceReply::Tab {
                tab: binding.summary(id),
            };
            *tab.state.lock().unwrap_or_else(|e| e.into_inner()) = Some(binding);
            Ok(result)
        }
        .await;
        if prepare.is_err() {
            self.tabs
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&id);
        }
        prepare
    }

    async fn command(
        &self,
        manager: &ProfileManager,
        principal: &str,
        id: Uuid,
        generation: u64,
        command: TabCommand,
    ) -> Result<WorkspaceReply, BrowserError> {
        let tab = self
            .tabs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&id)
            .filter(|tab| tab.principal == principal)
            .cloned()
            .ok_or_else(|| missing(id))?;
        if matches!(command, TabCommand::Close) {
            let old = {
                let mut state = tab.state.lock().unwrap_or_else(|e| e.into_inner());
                current(&state, id, generation)?;
                state.take().expect("current binding")
            };
            let _permit = tab.operation.lock().await;
            let backend = manager.workspace_backend(principal, old.engine)?;
            if let Err(error) = backend.close_tab(&old.target).await {
                let mut restored = old;
                restored.generation += 1;
                restored.reopen_epoch = None;
                restored.warning = Some(error.to_string());
                *tab.state.lock().unwrap_or_else(|e| e.into_inner()) = Some(restored);
                return Err(error);
            }
            self.tabs
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&id);
            return Ok(WorkspaceReply::Closed);
        }

        let _permit = tab.operation.lock().await;
        let mut binding = tab.binding(id, generation)?;
        let backend = manager.workspace_backend(principal, binding.engine)?;
        manager.touch_tab(backend.profile_name(), &binding.target);
        match command {
            TabCommand::Frame => {
                let result = capture(manager, &backend, &mut binding, false).await;
                if let Err(error) = &result {
                    let eligible =
                        binding.reopen_epoch.take().is_some() && unsupported_render(error);
                    tab.publish(id, generation, binding.clone())?;
                    if eligible {
                        return self.recover(manager, &tab, id, binding).await;
                    }
                }
                let frame = result?;
                let summary = binding.summary(id);
                tab.publish(id, generation, binding)?;
                return Ok(WorkspaceReply::Frame {
                    tab: summary,
                    frame,
                });
            }
            TabCommand::Navigate { url } => {
                let url = checked_url(manager, &url).await?;
                binding.generation += 1;
                binding.reopen_epoch = None;
                tab.publish(id, generation, binding.clone())?;
                navigate(&backend, &mut binding, url).await;
            }
            TabCommand::Reload => {
                binding.generation += 1;
                binding.reopen_epoch = None;
                tab.publish(id, generation, binding.clone())?;
                binding.warning = backend
                    .history(&binding.target, HistoryNav::Refresh)
                    .await
                    .err()
                    .map(|error| error.to_string());
            }
            TabCommand::RecoverChromium => return self.recover(manager, &tab, id, binding).await,
            TabCommand::Input {
                document_epoch,
                event,
            } => {
                if matches!(event, HumanInputEvent::Navigate { .. })
                    || !crate::browser::live::control::valid_event(&event, &VIEWPORT)
                {
                    return Err(BrowserError::ActionFailed(
                        "invalid desktop browser input".into(),
                    ));
                }
                binding.reopen_epoch = None;
                tab.publish(id, generation, binding.clone())?;
                let current_url = landed_url(&backend, &binding.target).await?;
                checked_url(manager, &current_url).await?;
                backend
                    .handle()
                    .await?
                    .live_owner()
                    .dispatch_workspace_input(&binding.target, document_epoch, event)
                    .await?;
            }
            TabCommand::Close => unreachable!("close is admitted before the operation gate"),
        }
        let summary = binding.summary(id);
        tab.publish(id, binding.generation, binding)?;
        Ok(WorkspaceReply::Tab { tab: summary })
    }

    async fn recover(
        &self,
        manager: &ProfileManager,
        tab: &Tab,
        id: Uuid,
        source: Binding,
    ) -> Result<WorkspaceReply, BrowserError> {
        if source.engine != Engine::Obscura {
            return Err(BrowserError::ActionFailed(
                "Chromium is already in use".into(),
            ));
        }
        let url = checked_url(manager, &source.entry_url).await?;
        self.ensure_running()?;
        let candidate = manager.workspace_backend(&tab.principal, Engine::Chromium)?;
        let target = create_target(&candidate).await?;
        let prepare = async {
            candidate.navigate(&target, &url).await?;
            let mut binding = Binding {
                target: target.clone(),
                engine: Engine::Chromium,
                generation: source.generation + 1,
                entry_url: url.clone(),
                url,
                reopen_epoch: None,
                warning: None,
            };
            let frame = capture(manager, &candidate, &mut binding, true).await?;
            let summary = binding.summary(id);
            let mut state = tab.state.lock().unwrap_or_else(|e| e.into_inner());
            self.ensure_running()?;
            current(&state, id, source.generation)?;
            *state = Some(binding);
            Ok(WorkspaceReply::Frame {
                tab: summary,
                frame,
            })
        }
        .await;
        if prepare.is_ok() {
            let previous = manager.workspace_backend(&tab.principal, source.engine)?;
            retire(&previous, &source.target).await;
        } else {
            retire(&candidate, &target).await;
        }
        prepare
    }
}

impl Tab {
    fn binding(&self, id: Uuid, expected: u64) -> Result<Binding, BrowserError> {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        current(&state, id, expected).cloned()
    }

    fn publish(&self, id: Uuid, expected: u64, binding: Binding) -> Result<(), BrowserError> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        current(&state, id, expected)?;
        *state = Some(binding);
        Ok(())
    }
}

fn current(state: &Option<Binding>, id: Uuid, expected: u64) -> Result<&Binding, BrowserError> {
    let binding = state.as_ref().ok_or_else(|| missing(id))?;
    if binding.generation != expected {
        return Err(BrowserError::ActionFailed(
            "desktop tab generation changed".into(),
        ));
    }
    Ok(binding)
}

fn missing(id: Uuid) -> BrowserError {
    BrowserError::TabNotFound(id.to_string())
}

async fn checked_url(manager: &ProfileManager, text: &str) -> Result<String, BrowserError> {
    let url =
        url::Url::parse(text).map_err(|error| BrowserError::NavigationFailed(error.to_string()))?;
    if !matches!(url.scheme(), "http" | "https") || url.as_str().len() > 4096 {
        return Err(BrowserError::NavigationFailed(
            "desktop tabs require a bounded HTTP(S) URL".into(),
        ));
    }
    manager
        .check_navigation(url.as_str())
        .await
        .map_err(|error| BrowserError::NavigationFailed(error.to_string()))?;
    Ok(url.into())
}

async fn create_target(backend: &CdpBackend) -> Result<String, BrowserError> {
    let target = backend.create_workspace_tab().await?;
    if let Err(error) = backend
        .resize(&target, VIEWPORT.width, VIEWPORT.height)
        .await
    {
        retire(backend, &target).await;
        return Err(error);
    }
    Ok(target)
}

async fn retire(backend: &CdpBackend, target: &str) {
    if let Err(error) = backend.close_tab(target).await {
        tracing::warn!(%error, "Could not retire desktop browser target");
    }
}

async fn landed_url(backend: &CdpBackend, target: &str) -> Result<String, BrowserError> {
    let handle = backend.handle().await?;
    let session = handle.ensure_tab(target).await?;
    page::get_frame_tree(&handle.conn, Some(&session))
        .await
        .map(|tree| tree.frame.url)
        .map_err(|error| map_cdp_err(backend.engine(), "Page.getFrameTree", error))
}

async fn navigate(backend: &CdpBackend, binding: &mut Binding, url: String) {
    binding.entry_url = url.clone();
    binding.url = url.clone();
    let result = async {
        backend.navigate(&binding.target, &url).await?;
        let landed = landed_url(backend, &binding.target).await?;
        if binding.engine == Engine::Obscura && landed == url {
            binding.reopen_epoch = Some(
                backend
                    .handle()
                    .await?
                    .live_owner()
                    .document_epoch(&binding.target),
            );
        }
        binding.url = landed;
        Ok::<_, BrowserError>(())
    }
    .await;
    binding.warning = result.err().map(|error| error.to_string());
}

async fn capture(
    manager: &ProfileManager,
    backend: &CdpBackend,
    binding: &mut Binding,
    validate_pixels: bool,
) -> Result<WorkspaceFrame, BrowserError> {
    let owner = backend.handle().await?.live_owner();
    let document_epoch = owner.document_epoch(&binding.target);
    let url = landed_url(backend, &binding.target).await?;
    checked_url(manager, &url).await?;
    binding.reopen_epoch = binding
        .reopen_epoch
        .filter(|epoch| *epoch == document_epoch && url == binding.entry_url);
    let shot = backend
        .screenshot(
            &binding.target,
            ScreenshotOpts {
                full_page: false,
                format: "jpeg".into(),
            },
        )
        .await;
    if owner.document_epoch(&binding.target) != document_epoch
        || landed_url(backend, &binding.target).await? != url
    {
        binding.reopen_epoch = None;
        return Err(BrowserError::ActionFailed(
            "page changed during frame capture".into(),
        ));
    }
    let shot = shot?;
    if shot.png_bytes.len() > MAX_FRAME_BYTES
        || !shot.png_bytes.starts_with(&[0xff, 0xd8, 0xff])
        || !shot.png_bytes.ends_with(&[0xff, 0xd9])
    {
        return Err(BrowserError::ActionFailed(
            "invalid or oversized browser frame".into(),
        ));
    }
    if validate_pixels {
        let decode = || -> image::ImageResult<bool> {
            let decoder = JpegDecoder::new(Cursor::new(&shot.png_bytes))?;
            if decoder.dimensions() != (VIEWPORT.width, VIEWPORT.height) {
                return Ok(false);
            }
            let mut pixels = vec![0; decoder.total_bytes() as usize];
            decoder.read_image(&mut pixels)?;
            Ok(true)
        };
        if !matches!(decode(), Ok(true)) {
            return Err(BrowserError::ActionFailed(
                "invalid Chromium first frame".into(),
            ));
        }
    }
    binding.url = url;
    Ok(WorkspaceFrame {
        document_epoch,
        viewport: VIEWPORT,
        jpeg_base64_chunks: shot
            .png_bytes
            .chunks(FRAME_CHUNK_BYTES)
            .map(|chunk| BASE64_STANDARD.encode(chunk))
            .collect(),
    })
}

fn unsupported_render(error: &BrowserError) -> bool {
    matches!(error, BrowserError::Cdp { engine: Engine::Obscura, method, code: -32601, .. }
        if method == "Page.captureScreenshot")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser::cdp_backend::test_support::wire_session;
    use crate::browser::engine::EngineHandle;
    use aleph_cdp::testkit::{FakeCdpServer, Responder};
    use aleph_cdp::{CdpConnection, ConnectOptions};
    use serde_json::json;
    use std::time::Duration;

    const URL: &str = "https://93.184.216.34/";
    const OWNER: &str = "desktop-owner";

    async fn engine(manager: &ProfileManager, kind: Engine, target: &str) -> FakeCdpServer {
        let server = FakeCdpServer::start(FakeCdpServer::scripted(vec![])).await;
        wire_session(&server, "S1");
        server.on(
            "Target.createTarget",
            Responder::Reply(json!({"targetId": target})),
        );
        server.on(
            "Target.closeTarget",
            Responder::Reply(json!({"success": true})),
        );
        server.on(
            "Page.navigate",
            Responder::Reply(json!({"frameId": "F1", "loaderId": "L1"})),
        );
        server.on(
            "Page.getFrameTree",
            Responder::Reply(json!({
                "frameTree": { "frame": { "id": "F1", "loaderId": "L1", "url": URL } }
            })),
        );
        let backend = manager.workspace_backend(OWNER, kind).unwrap();
        let profile = backend.profile_name();
        let connection = CdpConnection::connect(
            &server.ws_url(),
            ConnectOptions {
                command_timeout: Duration::from_secs(2),
            },
        )
        .await
        .unwrap();
        manager
            .engines()
            .insert_for_test(
                profile,
                Arc::new(EngineHandle::for_test(kind, profile, connection)),
            )
            .await;
        server
    }

    async fn finish_navigation(server: &FakeCdpServer, ordinal: usize) {
        tokio::time::timeout(Duration::from_secs(2), async {
            while server.received_for("Page.navigate").len() < ordinal {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("navigation reached the chosen engine");
        server.push_event(json!({
            "method": "Page.frameNavigated", "sessionId": "S1",
            "params": { "frame": { "id": "F1", "loaderId": "L1", "url": URL } }
        }));
        server
            .push_event(json!({"method": "Page.loadEventFired", "sessionId": "S1", "params": {}}));
    }

    fn request(tab: &WorkspaceTab, command: TabCommand) -> WorkspaceRequest {
        WorkspaceRequest::Tab {
            tab: tab.id,
            generation: tab.generation,
            command,
        }
    }

    #[tokio::test]
    async fn automatic_handoff_publishes_only_a_valid_candidate_and_expires_the_source() {
        let manager = ProfileManager::new(Default::default());
        let source = engine(&manager, Engine::Obscura, "source").await;
        let candidate = engine(&manager, Engine::Chromium, "candidate").await;
        let workspace = Workspace::default();
        let open = workspace.execute(&manager, OWNER, WorkspaceRequest::Open { url: URL.into() });
        let (open, ()) = tokio::join!(open, finish_navigation(&source, 1));
        let WorkspaceReply::Tab { tab } = open.unwrap() else {
            panic!("expected tab")
        };
        assert!(tab.warning.is_none(), "{:?}", tab.warning);
        assert!(workspace
            .execute(&manager, "another-owner", request(&tab, TabCommand::Frame))
            .await
            .is_err());

        source.on(
            "Page.captureScreenshot",
            Responder::Error {
                code: -32601,
                message: "unsupported".into(),
            },
        );
        candidate.on(
            "Page.captureScreenshot",
            Responder::Reply(json!({"data": "eA=="})),
        );
        let failed = workspace.execute(&manager, OWNER, request(&tab, TabCommand::Frame));
        let (failed, ()) = tokio::join!(failed, finish_navigation(&candidate, 1));
        assert!(failed.is_err());
        assert!(source.received_for("Target.closeTarget").is_empty());
        assert_eq!(candidate.received_for("Target.closeTarget").len(), 1);
        assert!(workspace
            .execute(&manager, OWNER, request(&tab, TabCommand::Frame))
            .await
            .is_err());
        assert_eq!(
            candidate.received_for("Target.createTarget").len(),
            1,
            "one automatic attempt per entry"
        );

        let new_entry = workspace.execute(
            &manager,
            OWNER,
            request(&tab, TabCommand::Navigate { url: URL.into() }),
        );
        let (new_entry, ()) = tokio::join!(new_entry, finish_navigation(&source, 2));
        let WorkspaceReply::Tab { tab } = new_entry.unwrap() else {
            panic!("expected tab")
        };
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut jpeg)
            .encode(
                &vec![255; (VIEWPORT.width * VIEWPORT.height) as usize],
                VIEWPORT.width,
                VIEWPORT.height,
                image::ExtendedColorType::L8,
            )
            .unwrap();
        candidate.on(
            "Page.captureScreenshot",
            Responder::Reply(json!({"data": BASE64_STANDARD.encode(jpeg)})),
        );
        let recovered = workspace.execute(&manager, OWNER, request(&tab, TabCommand::Frame));
        let (recovered, ()) = tokio::join!(recovered, finish_navigation(&candidate, 2));
        let WorkspaceReply::Frame { tab: next, .. } = recovered.unwrap() else {
            panic!("expected frame")
        };
        assert_eq!(next.id, tab.id);
        assert_eq!(next.generation, tab.generation + 1);
        assert_eq!(next.engine, "chromium");
        assert_eq!(source.received_for("Target.closeTarget").len(), 1);
        assert!(workspace
            .execute(&manager, OWNER, request(&tab, TabCommand::Frame))
            .await
            .is_err());
        assert!(matches!(
            workspace
                .execute(&manager, OWNER, request(&next, TabCommand::Close))
                .await,
            Ok(WorkspaceReply::Closed)
        ));
    }
}
