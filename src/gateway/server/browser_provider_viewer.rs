//! Gateway authorization and forwarding for a generation-bound provider viewer.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use aleph_browser_provider_ipc::{
    AttachViewer, BulkMessage, ControlEvent, Event, Reply, Request, ViewerAttachment, ViewerInput,
    ViewerInputReply,
};
use aleph_protocol::browser_live::{
    BrowserLiveSnapshot, BrowserLiveState, InterventionEnd, RedactionStatus, ResourceBinding,
    ViewerClientMessage, ViewerPermission, ViewerServerMessage, ViewerWsFrame,
};
use axum::extract::ws::{Message, WebSocket};
use tokio::sync::{broadcast, watch};

use crate::browser::error::BrowserError;
use crate::browser::live::grant::{ExchangedGrant, ViewerGrantStore};
use crate::browser::live::provider_previews::ProviderPreviews;
use crate::browser::live::resource::ResourceRegistry;
use crate::gateway::browser_provider::{
    BrowserProviderDemand, BrowserProviderLease, BrowserProviderRuntime,
};

use super::browser_viewer_route::send_server;

const CONTROL_TIMEOUT: Duration = Duration::from_secs(4);

pub(super) struct ProviderViewerBackend {
    pub runtime: BrowserProviderRuntime,
    pub previews: Arc<ProviderPreviews>,
    pub resources: ResourceRegistry,
}

impl ProviderViewerBackend {
    pub async fn prepare(
        &self,
        grant: &ExchangedGrant,
    ) -> Result<PreparedProviderViewer, BrowserError> {
        let denied = || BrowserError::ActionFailed("viewer target is no longer available".into());
        let resource = self
            .resources
            .get_active_for(&grant.resource_id, &grant.binding.principal)
            .ok_or_else(denied)?;
        if resource.binding
            != (ResourceBinding::Browser {
                viewer: grant.binding.clone(),
            })
            || resource.redaction != RedactionStatus::Safe
            || grant.expires_at_ms > resource.expires_at_ms
        {
            return Err(denied());
        }
        let lease = self.runtime.ready_lease_if_available().ok_or_else(denied)?;
        let epoch = self
            .previews
            .viewer_epoch(
                &grant.resource_id,
                &grant.binding.target,
                lease.generation(),
            )
            .ok_or_else(denied)?;
        let demand = self.runtime.hold(&lease).map_err(|_| denied())?;
        let mut events = lease.subscribe_control();
        let frames = ProviderFrames::new(lease.subscribe_bulk(), &grant.permissions);
        let request = Request::AttachViewer {
            viewer: AttachViewer {
                resource_id: grant.resource_id.clone(),
                binding: grant.binding.clone(),
                permissions: grant.permissions.clone(),
                expires_at_ms: grant.expires_at_ms,
                document_epoch: epoch,
            },
        };
        let attachment = match tokio::time::timeout(
            CONTROL_TIMEOUT,
            self.runtime.execute(&lease, request),
        )
        .await
        {
            Ok(Ok(Reply::ViewerAttached { attachment }))
                if attachment.generation == lease.generation()
                    && attachment.binding == grant.binding
                    && attachment.document_epoch == epoch =>
            {
                attachment
            }
            Ok(Ok(Reply::Failed { .. })) => return Err(denied()),
            _ => {
                self.runtime.fence(&lease);
                return Err(denied());
            }
        };
        let transport = Attachment {
            runtime: self.runtime.clone(),
            lease,
            attachment,
            demand: Some(demand),
            close: watch::channel(false).0,
        };
        let state = tokio::time::timeout(CONTROL_TIMEOUT, async {
            loop {
                let event = events.recv().await.ok()?;
                match event.event {
                    Event::ViewerState { attachment, state }
                        if attachment == transport.attachment =>
                    {
                        break Some(state)
                    }
                    Event::ViewerReleased { attachment, .. }
                        if attachment == transport.attachment =>
                    {
                        break None
                    }
                    _ => {}
                }
            }
        })
        .await
        .ok()
        .flatten()
        .filter(|state| state.binding == grant.binding && state.resource_id == grant.resource_id)
        .ok_or_else(denied)?;
        let snapshot = BrowserLiveSnapshot {
            resource,
            connection_epoch: state.connection_epoch,
            stream_epoch: state.stream_epoch,
            last_frame_seq: 0,
            viewport_css_px: state.viewport_css_px.clone(),
            controller: state.controller.clone(),
            control_epoch: state.control_epoch,
        };
        Ok(PreparedProviderViewer {
            snapshot,
            state,
            transport,
            events,
            frames,
            previews: self.previews.clone(),
            expires_at_ms: grant.expires_at_ms,
        })
    }
}

struct Attachment {
    runtime: BrowserProviderRuntime,
    lease: BrowserProviderLease,
    attachment: ViewerAttachment,
    demand: Option<BrowserProviderDemand>,
    close: watch::Sender<bool>,
}

impl Drop for Attachment {
    fn drop(&mut self) {
        let Ok(executor) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let runtime = self.runtime.clone();
        let lease = self.lease.clone();
        let attachment = self.attachment.clone();
        let request = if *self.close.borrow() {
            Request::RevokeViewer {
                attachment,
                reason: InterventionEnd::Revoked,
            }
        } else {
            Request::ReleaseViewer { attachment }
        };
        let demand = self.demand.take();
        executor.spawn(async move {
            let _demand = demand;
            if lease.is_closed() {
                return;
            }
            if !matches!(
                tokio::time::timeout(CONTROL_TIMEOUT, runtime.execute(&lease, request)).await,
                Ok(Ok(Reply::Acknowledged))
            ) {
                runtime.fence(&lease);
            }
        });
    }
}

pub(super) struct PreparedProviderViewer {
    pub snapshot: BrowserLiveSnapshot,
    state: BrowserLiveState,
    transport: Attachment,
    events: broadcast::Receiver<ControlEvent>,
    frames: ProviderFrames,
    previews: Arc<ProviderPreviews>,
    expires_at_ms: i64,
}

struct ProviderFrames {
    bulk: broadcast::Receiver<BulkMessage>,
    can_receive_frames: bool,
}

impl ProviderFrames {
    fn new(bulk: broadcast::Receiver<BulkMessage>, permissions: &[ViewerPermission]) -> Self {
        Self {
            bulk,
            can_receive_frames: permissions.contains(&ViewerPermission::Frames),
        }
    }

    async fn recv(
        &mut self,
        attachment: &ViewerAttachment,
        state: &BrowserLiveState,
        last_frame: &mut Option<u64>,
    ) -> Result<Option<Vec<u8>>, ()> {
        if !self.can_receive_frames {
            return std::future::pending().await;
        }
        match self.bulk.recv().await {
            Ok(BulkMessage::Frame { frame })
                if frame.attachment == *attachment
                    && frame.header.binding == state.binding
                    && frame.header.resource_id == state.resource_id
                    && frame.header.connection_epoch == state.connection_epoch
                    && frame.header.stream_epoch == state.stream_epoch
                    && last_frame.is_none_or(|previous| frame.header.seq > previous) =>
            {
                *last_frame = Some(frame.header.seq);
                ViewerWsFrame {
                    header: frame.header,
                    jpeg_payload: frame.jpeg,
                }
                .encode()
                .map(Some)
                .map_err(|_| ())
            }
            Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => Ok(None),
            Err(broadcast::error::RecvError::Closed) => Err(()),
        }
    }
}

fn shares_control(
    own: &ViewerAttachment,
    current: &BrowserLiveState,
    source: &ViewerAttachment,
    next: &BrowserLiveState,
) -> bool {
    own.generation == source.generation
        && own.document_epoch == source.document_epoch
        && own.binding == source.binding
        && current.binding == next.binding
        && current.resource_id == next.resource_id
        && current.connection_epoch == next.connection_epoch
        && current.stream_epoch == next.stream_epoch
        && current.control_epoch < next.control_epoch
}

impl PreparedProviderViewer {
    pub(super) fn current(&self) -> bool {
        let attachment = &self.transport.attachment;
        !*self.transport.close.borrow()
            && !self.transport.lease.is_closed()
            && chrono::Utc::now().timestamp_millis() < self.expires_at_ms
            && self.previews.viewer_epoch(
                &self.state.resource_id,
                &attachment.binding.target,
                attachment.generation,
            ) == Some(attachment.document_epoch)
    }

    pub(super) fn close_signal(&self) -> watch::Sender<bool> {
        self.transport.close.clone()
    }

    pub(super) async fn selection(
        &self,
        input: ViewerInput,
    ) -> Result<ViewerInputReply, BrowserError> {
        let unavailable = || BrowserError::ActionFailed("preview is no longer available".into());
        let mut revoked = self.transport.close.subscribe();
        if !self.current() {
            return Err(unavailable());
        }
        let request = Request::ViewerInput {
            attachment: self.transport.attachment.clone(),
            input,
        };
        let reply = tokio::select! {
            biased;
            _ = revoked.changed() => return Err(unavailable()),
            result = tokio::time::timeout(CONTROL_TIMEOUT, self.transport.runtime.execute(&self.transport.lease, request)) => result,
        };
        if !self.current() {
            return Err(unavailable());
        }
        match reply {
            Ok(Ok(Reply::ViewerInput { result })) => Ok(result),
            _ => Err(BrowserError::ActionFailed(
                "preview changed or could not be captured; refresh it and try again".into(),
            )),
        }
    }

    pub async fn run(mut self, socket: &mut WebSocket, grants: &ViewerGrantStore, grant_id: &str) {
        let signal = self.transport.close.clone();
        let mut closed = signal.subscribe();
        if !grants.publish_remote(
            grant_id,
            Box::new(move || {
                signal.send_replace(true);
            }),
        ) || !self.current()
        {
            return;
        }
        // The HTTP exchange supplies the snapshot. AuthOk commits the live
        // socket, including for clients that never request an Attach refresh.
        if !self
            .send(
                socket,
                ViewerServerMessage::State {
                    state: self.state.clone(),
                },
            )
            .await
        {
            return;
        }
        let mut last_frame = None;
        let remaining = self
            .expires_at_ms
            .saturating_sub(chrono::Utc::now().timestamp_millis())
            .max(0) as u64;
        let expiry = tokio::time::sleep(Duration::from_millis(remaining));
        tokio::pin!(expiry);
        while self.current() {
            tokio::select! {
                biased;
                _ = closed.changed() => break,
                _ = &mut expiry => break,
                _ = self.transport.lease.wait_closed() => break,
                event = self.events.recv() => match event {
                    Ok(event) => match event.event {
                        Event::ViewerState { attachment, state } => {
                            let own = &self.transport.attachment;
                            if attachment == *own {
                                if state.binding != self.state.binding || state.resource_id != self.state.resource_id { break; }
                                if state.control_epoch < self.state.control_epoch { continue; }
                                self.state = state;
                            } else if shares_control(own, &self.state, &attachment, &state) {
                                // Only the controller is shared. Frames and release stay ticket-bound.
                                self.state.controller = state.controller;
                                self.state.control_epoch = state.control_epoch;
                            } else {
                                continue;
                            }
                            self.snapshot.controller = self.state.controller.clone();
                            self.snapshot.control_epoch = self.state.control_epoch;
                            self.snapshot.connection_epoch = self.state.connection_epoch;
                            self.snapshot.stream_epoch = self.state.stream_epoch;
                            self.snapshot.viewport_css_px = self.state.viewport_css_px.clone();
                            if !self.send(socket, ViewerServerMessage::State { state: self.state.clone() }).await { break; }
                        }
                        Event::ViewerReleased { attachment, .. } if attachment == self.transport.attachment => break,
                        _ => {}
                    },
                    Err(_) => { self.transport.runtime.fence(&self.transport.lease); break; }
                },
                message = socket.recv() => match message {
                    Some(Ok(Message::Text(text))) => {
                        let Ok(command) = serde_json::from_str::<ViewerClientMessage>(&text) else { break };
                        if let ViewerClientMessage::Attach { request } = command {
                            last_frame = last_frame.max(request.last_frame_seq);
                            if !self.send(socket, ViewerServerMessage::Snapshot { snapshot: self.snapshot.clone() }).await
                                || !self.send(socket, ViewerServerMessage::State { state: self.state.clone() }).await { break; }
                            continue;
                        }
                        if !self.current() { break; }
                        let input = match command {
                            ViewerClientMessage::Take { request } => ViewerInput::Take { request },
                            ViewerClientMessage::Cede { request } => ViewerInput::Cede { request },
                            ViewerClientMessage::Input { request } => ViewerInput::Input { input: request },
                            ViewerClientMessage::Attach { .. } => unreachable!(),
                        };
                        let request = Request::ViewerInput { attachment: self.transport.attachment.clone(), input };
                        let reply = tokio::select! {
                            biased;
                            _ = closed.changed() => break,
                            result = tokio::time::timeout(CONTROL_TIMEOUT, self.transport.runtime.execute(&self.transport.lease, request)) => result,
                        };
                        let message = match reply {
                            Ok(Ok(Reply::ViewerInput { result: ViewerInputReply::Control { result } })) => ViewerServerMessage::ControlResult { result },
                            Ok(Ok(Reply::ViewerInput { result: ViewerInputReply::Input { result } })) => ViewerServerMessage::InputResult { result },
                            Ok(Ok(Reply::Failed { .. })) => ViewerServerMessage::Error { code: "dispatch_failed".into() },
                            _ => { self.transport.runtime.fence(&self.transport.lease); break; }
                        };
                        if !self.send(socket, message).await { break; }
                    }
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => {},
                    _ => break,
                },
                frame = self.frames.recv(&self.transport.attachment, &self.state, &mut last_frame) => match frame {
                    Ok(Some(bytes)) => {
                        if !self.send_frame(socket, bytes).await { break; }
                    }
                    Ok(None) => {},
                    Err(()) => break,
                },
            }
        }
    }

    async fn while_current(&self, send: impl Future<Output = bool>) -> bool {
        let mut revoked = self.transport.close.subscribe();
        if !self.current() {
            return false;
        }
        tokio::select! {
            biased;
            _ = revoked.changed() => false,
            _ = self.transport.lease.wait_closed() => false,
            result = tokio::time::timeout(CONTROL_TIMEOUT, send) => result.unwrap_or(false),
        }
    }

    async fn send_frame(&self, socket: &mut WebSocket, bytes: Vec<u8>) -> bool {
        self.while_current(async { socket.send(Message::Binary(bytes.into())).await.is_ok() })
            .await
    }

    async fn send(&self, socket: &mut WebSocket, message: ViewerServerMessage) -> bool {
        self.while_current(send_server(socket, &message)).await
    }
}

#[cfg(test)]
mod tests {
    use futures::FutureExt;
    use std::num::NonZeroU64;

    use aleph_browser_provider_ipc::ViewerFrame;
    use aleph_protocol::browser_live::{
        BrowserTargetBinding, Controller, ConversationBinding, IssuerIdentity, ViewerBinding,
        ViewerWsFrameHeader, ViewportCssPx,
    };

    use super::*;

    fn fixture() -> (ViewerAttachment, BrowserLiveState) {
        let binding = ViewerBinding {
            principal: IssuerIdentity::User {
                user_id: "user-1".into(),
            },
            task: ConversationBinding {
                session_key: "agent:main:demo".into(),
                run_id: "run-1".into(),
            },
            target: BrowserTargetBinding {
                profile: "default".into(),
                browser_session_id: "bs-1".into(),
                target_id: "target-1".into(),
            },
        };
        let attachment = ViewerAttachment {
            id: NonZeroU64::new(1).unwrap(),
            generation: 1,
            binding: binding.clone(),
            document_epoch: 2,
        };
        let state = BrowserLiveState {
            resource_id: "res-1".into(),
            binding: binding.clone(),
            connection_epoch: 7,
            stream_epoch: 3,
            viewport_css_px: ViewportCssPx {
                width: 1280,
                height: 800,
            },
            controller: Controller::Agent,
            control_epoch: 0,
        };
        (attachment, state)
    }

    #[test]
    fn only_newer_control_from_the_same_live_resource_reaches_a_sibling() {
        let (own, current) = fixture();
        let mut source = own.clone();
        source.id = NonZeroU64::new(2).unwrap();
        let mut next = current.clone();
        next.control_epoch = 1;
        assert!(shares_control(&own, &current, &source, &next));
        assert!(!shares_control(&own, &next, &source, &next));
        assert!(!shares_control(&own, &next, &source, &current));
        for change in [
            |ticket: &mut ViewerAttachment| ticket.generation += 1,
            |ticket: &mut ViewerAttachment| ticket.document_epoch += 1,
            |ticket: &mut ViewerAttachment| ticket.binding.target.target_id.push('x'),
        ] {
            let mut foreign = source.clone();
            change(&mut foreign);
            assert!(!shares_control(&own, &current, &foreign, &next));
        }
        for change in [
            |state: &mut BrowserLiveState| state.resource_id.push('x'),
            |state: &mut BrowserLiveState| state.binding.task.run_id.push('x'),
            |state: &mut BrowserLiveState| state.connection_epoch += 1,
            |state: &mut BrowserLiveState| state.stream_epoch += 1,
        ] {
            let mut foreign = next.clone();
            change(&mut foreign);
            assert!(!shares_control(&own, &current, &source, &foreign));
        }
    }

    #[tokio::test]
    async fn provider_bulk_frames_require_frames_permission() {
        let (attachment, state) = fixture();
        let binding = attachment.binding.clone();
        let jpeg = vec![0xFF, 0xD8, 0xFF, 0xD9];
        use ViewerPermission::{Frames, HumanInput, Navigate};
        let (bulk, _) = broadcast::channel(1);
        let mut controls = [
            &[HumanInput][..],
            &[Navigate][..],
            &[HumanInput, Navigate][..],
        ]
        .map(|permissions| ProviderFrames::new(bulk.subscribe(), permissions));
        let viewers = [&[Frames][..], &[HumanInput, Frames][..]]
            .map(|permissions| ProviderFrames::new(bulk.subscribe(), permissions));
        bulk.send(BulkMessage::Frame {
            frame: ViewerFrame {
                attachment: attachment.clone(),
                header: ViewerWsFrameHeader {
                    version: 1,
                    resource_id: "res-1".into(),
                    binding: binding.clone(),
                    connection_epoch: 7,
                    stream_epoch: 3,
                    seq: 1,
                    captured_at_ms: 123,
                    viewport_css_px: state.viewport_css_px.clone(),
                    content_type: "image/jpeg".into(),
                },
                jpeg: jpeg.clone(),
            },
        })
        .unwrap();

        for control in &mut controls {
            assert!(
                control
                    .recv(&attachment, &state, &mut None)
                    .now_or_never()
                    .is_none(),
                "a control-only viewer received a ready provider frame"
            );
        }

        for mut viewer in viewers {
            let Some(Ok(Some(bytes))) = viewer.recv(&attachment, &state, &mut None).now_or_never()
            else {
                panic!("a viewer with Frames did not receive the ready provider frame");
            };
            let frame = ViewerWsFrame::decode_for(&bytes, "res-1", &binding, 7, 3).unwrap();
            assert_eq!(frame.header.seq, 1);
            assert_eq!(frame.jpeg_payload, jpeg);
        }
    }
}
