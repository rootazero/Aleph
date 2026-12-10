//! Desktop IPC adapter for a conversation's managed design preview.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aleph_browser_provider_ipc::{ViewerInput, ViewerInputReply};
use aleph_protocol::browser_live::{
    DesignPreviewOperation, DesignPreviewRequest, ViewerWsFrame, ViewerWsFrameHeader,
    DESIGN_PREVIEW_METHOD,
};
use aleph_sandbox_provider_ipc::{execution_modes, ExecutionMode};
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use serde_json::{json, Value};

use super::browser_provider_viewer::{PreparedProviderViewer, ProviderViewerBackend};
use super::browser_viewer_route::RouteBackend;
use super::GatewayServer;
use crate::browser::live::issuer::BrowserViewerIssuerState;
use crate::gateway::caller_identity::current_local_desktop_owner;
use crate::gateway::protocol::{
    JsonRpcRequest, JsonRpcResponse, INVALID_PARAMS, PERMISSION_DENIED,
};
use crate::gateway::router::SessionKey;
use crate::gateway::session_store::SessionStore;
use crate::gateway::visibility::session_visible_to;

const MAX_OPEN_VIEWERS: usize = 16;
const PREVIEW_UNAVAILABLE: i32 = -32033;

struct SelectionViewer {
    user: String,
    session: String,
    viewer: PreparedProviderViewer,
    frame: tokio::sync::Mutex<Option<ViewerWsFrameHeader>>,
}

type Viewers = Arc<Mutex<HashMap<String, Arc<SelectionViewer>>>>;

type Outcome = Result<Value, (i32, &'static str)>;
const DENIED: (i32, &str) = (
    PERMISSION_DENIED,
    "design preview is unavailable in this conversation",
);
const STALE: (i32, &str) = (
    PREVIEW_UNAVAILABLE,
    "preview changed or could not be captured; refresh it and try again",
);

struct DesignPreview {
    sessions: Arc<dyn SessionStore>,
    runtime: Option<DesignPreviewRuntime>,
}

struct DesignPreviewRuntime {
    issuer: Arc<BrowserViewerIssuerState>,
    backend: Arc<ProviderViewerBackend>,
    viewers: Viewers,
}

impl GatewayServer {
    pub(super) fn register_design_preview(&mut self) {
        let Some(sessions) = self.session_store.clone() else {
            return;
        };
        let runtime = match self.browser_viewer.as_ref() {
            Some((issuer, RouteBackend::Provider(backend))) => Some(DesignPreviewRuntime {
                issuer: issuer.clone(),
                backend: backend.clone(),
                viewers: Arc::default(),
            }),
            _ => None,
        };
        let preview = Arc::new(DesignPreview { sessions, runtime });
        self.handlers_mut()
            .register(DESIGN_PREVIEW_METHOD, move |request| {
                let preview = preview.clone();
                async move {
                    let id = request.id;
                    let Some(user) = current_local_desktop_owner() else {
                        return JsonRpcResponse::error(id, DENIED.0, DENIED.1);
                    };
                    let Some(params) = request.params.and_then(|params| {
                        serde_json::from_value::<DesignPreviewRequest>(params).ok()
                    }) else {
                        return JsonRpcResponse::error(
                            id,
                            INVALID_PARAMS,
                            "invalid design preview request",
                        );
                    };
                    match preview.execute(user, params).await {
                        Ok(value) => JsonRpcResponse::success(id, value),
                        Err((code, message)) => JsonRpcResponse::error(id, code, message),
                    }
                }
            });
    }
}

impl DesignPreview {
    async fn execute(&self, user: String, request: DesignPreviewRequest) -> Outcome {
        let session = request.session_key;
        let key = SessionKey::from_key_string(&session).ok_or(DENIED)?;
        if !matches!(&request.operation, DesignPreviewOperation::Close { .. })
            && !self.can_access(&user, &key).await
        {
            return Err(DENIED);
        }
        match (request.operation, &self.runtime) {
            (DesignPreviewOperation::List, runtime) => {
                let enabled = runtime
                    .as_ref()
                    .filter(|runtime| runtime.backend.runtime.snapshot().enabled);
                Ok(json!({
                    "resources": enabled
                        .map(|runtime| runtime.issuer.design_resources(&user, &session))
                        .unwrap_or_default(),
                    "runtime_available": enabled.is_some(),
                    "managed_launch_supported": execution_modes().contains(&ExecutionMode::Managed),
                }))
            }
            (_, None) => Err(DENIED),
            (DesignPreviewOperation::Decide { request }, Some(runtime)) => {
                if !runtime
                    .issuer
                    .design_resources(&user, &session)
                    .iter()
                    .any(|resource| resource.resource_id == request.resource_id)
                {
                    return Err(DENIED);
                }
                runtime.issuer.decide(&user, request).map_err(|_| DENIED)?;
                Ok(json!({ "updated": true }))
            }
            (DesignPreviewOperation::Open { resource_id }, Some(runtime)) => {
                runtime.open(user, session, resource_id).await
            }
            (DesignPreviewOperation::Frame { viewer_id }, Some(runtime)) => {
                let entry = runtime.entry(&viewer_id, &user, &session)?;
                let mut displayed = entry.frame.lock().await;
                let ViewerInputReply::SelectionFrame { frame } = entry
                    .viewer
                    .selection(ViewerInput::SelectFrame)
                    .await
                    .map_err(|_| STALE)?
                else {
                    return Err(STALE);
                };
                if !self.can_access(&user, &key).await
                    || !entry.viewer.current()
                    || frame.header.binding
                        != *entry
                            .viewer
                            .snapshot
                            .resource
                            .viewer_binding()
                            .ok_or(DENIED)?
                    || frame.header.resource_id != entry.viewer.snapshot.resource.resource_id
                {
                    return Err(DENIED);
                }
                let header = frame.header;
                let bytes = ViewerWsFrame {
                    header: header.clone(),
                    jpeg_payload: frame.jpeg,
                }
                .encode()
                .map_err(|_| STALE)?;
                *displayed = Some(header);
                Ok(json!({ "frame": STANDARD.encode(bytes) }))
            }
            (DesignPreviewOperation::Capture { viewer_id, request }, Some(runtime)) => {
                let entry = runtime.entry(&viewer_id, &user, &session)?;
                let displayed = entry.frame.lock().await;
                if !displayed
                    .as_ref()
                    .is_some_and(|header| request.matches_frame(header))
                {
                    return Err(STALE);
                }
                let ViewerInputReply::CapturedElement { result } = entry
                    .viewer
                    .selection(ViewerInput::CaptureElement { request })
                    .await
                    .map_err(|_| STALE)?
                else {
                    return Err(STALE);
                };
                if !self.can_access(&user, &key).await || !entry.viewer.current() {
                    return Err(DENIED);
                }
                Ok(json!(result))
            }
            (DesignPreviewOperation::Close { viewer_id }, Some(runtime)) => {
                runtime.entry(&viewer_id, &user, &session)?;
                runtime
                    .issuer
                    .revoke(&user, &viewer_id)
                    .map_err(|_| DENIED)?;
                Ok(json!({ "closed": true }))
            }
        }
    }

    async fn can_access(&self, user: &str, key: &SessionKey) -> bool {
        if key.is_tool_operation() {
            return false;
        }
        matches!(self.sessions.get_metadata(key).await, Ok(Some(meta)) if session_visible_to(&meta, user))
    }
}

impl DesignPreviewRuntime {
    fn entry(
        &self,
        viewer_id: &str,
        user: &str,
        session: &str,
    ) -> Result<Arc<SelectionViewer>, (i32, &'static str)> {
        self.viewers
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(viewer_id)
            .filter(|entry| entry.user == user && entry.session == session)
            .cloned()
            .ok_or(DENIED)
    }

    async fn open(&self, user: String, session: String, resource_id: String) -> Outcome {
        let grant = self
            .issuer
            .issue_selection(&user, &session, resource_id)
            .map_err(|_| DENIED)?;
        let viewer_id = grant.grant_id.clone();
        let result = self.attach(user, session, &grant).await;
        if result.is_err() {
            self.issuer.grants.revoke(&viewer_id);
        }
        result
    }

    async fn attach(
        &self,
        user: String,
        session: String,
        grant: &crate::browser::live::grant::ExchangedGrant,
    ) -> Outcome {
        let viewer = self.backend.prepare(grant).await.map_err(|_| STALE)?;
        let close = viewer.close_signal();
        let mut closed = close.subscribe();
        if !self.issuer.grants.publish_remote(
            &grant.grant_id,
            Box::new(move || {
                close.send_replace(true);
            }),
        ) {
            return Err(DENIED);
        }
        let viewer_id = grant.grant_id.clone();
        {
            let mut viewers = self
                .viewers
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if viewers.len() >= MAX_OPEN_VIEWERS || !viewer.current() {
                return Err(DENIED);
            }
            viewers.insert(
                viewer_id.clone(),
                Arc::new(SelectionViewer {
                    user,
                    session,
                    viewer,
                    frame: tokio::sync::Mutex::new(None),
                }),
            );
        }
        let viewers = Arc::downgrade(&self.viewers);
        let grants = self.issuer.grants.clone();
        let expiry = Duration::from_millis(
            grant
                .expires_at_ms
                .saturating_sub(chrono::Utc::now().timestamp_millis())
                .max(0) as u64,
        );
        let cleanup_id = viewer_id.clone();
        tokio::spawn(async move {
            if !*closed.borrow() {
                let _ = tokio::time::timeout(expiry, closed.changed()).await;
            }
            grants.revoke(&cleanup_id);
            if let Some(viewers) = viewers.upgrade() {
                viewers
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .remove(&cleanup_id);
            }
        });
        Ok(json!({ "viewer_id": viewer_id }))
    }
}
