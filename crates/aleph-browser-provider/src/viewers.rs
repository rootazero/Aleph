use std::collections::HashMap;
use std::io;
use std::num::NonZeroU64;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use aleph_browser_provider_ipc::{
    AttachViewer, BoundaryCause, BrowserReceipt, BulkMessage, ControlEvent, ControlMessage, Event,
    FailureKind, ViewerAttachment, ViewerFrame, ViewerInput, ViewerInputReply,
};
use aleph_protocol::browser_live::{
    BrowserTargetBinding, ClosedReason, HumanInputEvent, HumanInputResult, InterventionEnd,
    ViewerPermission, ViewerWsFrameHeader, ViewportCssPx,
};
use tokio::sync::{mpsc, watch};

use crate::browser::cdp_backend::BrowserOperationRecord;
use crate::browser::error::BrowserError;
use crate::browser::live::control::{TargetControl, ViewerLease};
use crate::browser::live::navigation_gate::{
    BoundaryScope, DocumentBoundary, DocumentBoundarySink, OwnerTerminalSink,
};
use crate::browser::live::owner_registry::{LiveOwnerRegistry, OwnerRouteLease};
use crate::browser::live::selection::FrozenFrame;
use crate::browser::live::stream_hub::LatestFrameReceiver;
use crate::browser::live::AttachmentLease;
use crate::browser::manager::ProfileManager;
use crate::dispatch::DispatchError;

pub(crate) struct ControlOutput {
    pub messages: mpsc::Sender<ControlMessage>,
    pub failed: watch::Sender<bool>,
    generation: u64,
    sequence: Mutex<u64>,
}

impl ControlOutput {
    pub fn new(
        generation: u64,
        messages: mpsc::Sender<ControlMessage>,
        failed: watch::Sender<bool>,
    ) -> Self {
        Self {
            messages,
            failed,
            generation,
            sequence: Mutex::new(0),
        }
    }

    fn emit(&self, event: Event) -> std::result::Result<(), BrowserError> {
        let mut sequence = self
            .sequence
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if let Some(seq) = sequence.checked_add(1).and_then(NonZeroU64::new) {
            let message = ControlMessage::Event {
                event: ControlEvent {
                    generation: self.generation,
                    seq,
                    event,
                },
            };
            if self.messages.try_send(message).is_ok() {
                *sequence = seq.get();
                return Ok(());
            }
        }
        self.failed.send_replace(true);
        Err(BrowserError::ActionFailed(
            "reliable viewer control output closed or full".into(),
        ))
    }
}

#[derive(Default)]
struct Attachments(Mutex<HashMap<NonZeroU64, Arc<Attachment>>>);

struct Attachment {
    ticket: ViewerAttachment,
    route: OwnerRouteLease,
    control: Arc<TargetControl>,
    lease: ViewerLease,
    stream: tokio::sync::Mutex<Option<AttachmentLease>>,
    selection: Option<tokio::sync::Mutex<Option<(ViewerWsFrameHeader, FrozenFrame)>>>,
}

impl Attachment {
    fn current(&self) -> bool {
        !self.lease.closed()
            && self.route.validate().is_ok()
            && self
                .route
                .owner()
                .document_epoch(&self.ticket.binding.target.target_id)
                == self.ticket.document_epoch
    }
}

struct Lifecycle {
    attachments: Arc<Attachments>,
    output: Arc<ControlOutput>,
}

impl Lifecycle {
    fn remove_matching(
        &self,
        profile: &str,
        session: &str,
        target: Option<&str>,
        reason: InterventionEnd,
    ) {
        let mut table = self
            .attachments
            .0
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut ended = Vec::new();
        table.retain(|_, entry| {
            let binding = &entry.ticket.binding.target;
            let matches = binding.profile == profile
                && binding.browser_session_id == session
                && target.is_none_or(|target| binding.target_id == target);
            if matches {
                ended.push(entry.clone());
            }
            !matches
        });
        drop(table);
        for entry in ended {
            let _ = entry.control.invalidate(reason.clone());
        }
    }
}

impl DocumentBoundarySink for Lifecycle {
    fn document_boundary(&self, boundary: &DocumentBoundary) {
        use crate::browser::live::navigation_gate::BoundaryCause as OwnerCause;
        let target_id = match &boundary.scope {
            BoundaryScope::Target(id) => Some(id.clone()),
            BoundaryScope::AllTargets => None,
        };
        self.remove_matching(
            &boundary.profile,
            &boundary.browser_session_id,
            target_id.as_deref(),
            InterventionEnd::Revoked,
        );
        let cause = match boundary.cause {
            OwnerCause::TopLevelNavigation => BoundaryCause::TopLevelNavigation,
            OwnerCause::SameDocumentNavigation => BoundaryCause::SameDocumentNavigation,
            OwnerCause::AgentNavigation => BoundaryCause::AgentNavigation,
            OwnerCause::HumanNavigation => BoundaryCause::HumanNavigation,
            OwnerCause::EventGap => BoundaryCause::EventGap,
            OwnerCause::Unattributed => BoundaryCause::Unattributed,
        };
        let _ = self.output.emit(Event::DocumentBoundary {
            profile: boundary.profile.clone(),
            browser_session_id: boundary.browser_session_id.clone(),
            target_id,
            epochs: boundary.epochs.clone(),
            cause,
        });
    }
}

impl OwnerTerminalSink for Lifecycle {
    fn target_destroyed(&self, profile: &str, browser_session_id: &str, target_id: &str) {
        self.remove_matching(
            profile,
            browser_session_id,
            Some(target_id),
            InterventionEnd::TargetClosed,
        );
        let _ = self.output.emit(Event::TargetClosed {
            target: BrowserTargetBinding {
                profile: profile.into(),
                browser_session_id: browser_session_id.into(),
                target_id: target_id.into(),
            },
            reason: ClosedReason::TargetClosed,
        });
    }

    fn owner_ended(&self, profile: &str, browser_session_id: &str, reason: ClosedReason) {
        self.remove_matching(
            profile,
            browser_session_id,
            None,
            InterventionEnd::EngineExited,
        );
        let _ = self.output.emit(Event::SessionClosed {
            profile: profile.into(),
            browser_session_id: browser_session_id.into(),
            reason,
        });
    }
}

pub(crate) struct Viewers {
    generation: u64,
    output: Arc<ControlOutput>,
    bulk: mpsc::Sender<BulkMessage>,
    routes: LiveOwnerRegistry,
    attachments: Arc<Attachments>,
    serial_attach: tokio::sync::Mutex<()>,
    next: AtomicU64,
}

impl Viewers {
    pub fn new(
        generation: u64,
        output: Arc<ControlOutput>,
        bulk: mpsc::Sender<BulkMessage>,
    ) -> Self {
        let attachments = Arc::new(Attachments::default());
        let routes = LiveOwnerRegistry::default();
        let lifecycle = Arc::new(Lifecycle {
            attachments: attachments.clone(),
            output: output.clone(),
        });
        routes.set_boundary_sink(lifecycle.clone());
        routes.set_terminal_sink(lifecycle);
        Self {
            generation,
            output,
            bulk,
            routes,
            attachments,
            serial_attach: Default::default(),
            next: AtomicU64::new(0),
        }
    }

    pub fn receipt(&self, record: BrowserOperationRecord) -> Result<BrowserReceipt, BrowserError> {
        let (route, _) = self.routes.register_operation_fresh(&record)?;
        Ok(BrowserReceipt {
            target: route.binding(),
            document_epoch: record.document_epoch(),
        })
    }

    pub async fn attach(
        self: &Arc<Self>,
        attach: AttachViewer,
    ) -> Result<ViewerAttachment, DispatchError> {
        let _serial = self.serial_attach.lock().await;
        let route = self
            .routes
            .lookup_exact(&attach.binding.target)
            .map_err(stale)?;
        let owner = route.owner();
        let target = &attach.binding.target.target_id;
        if owner.document_epoch(target) != attach.document_epoch {
            return Err(stale("viewer document epoch is no longer current"));
        }
        let stream = owner
            .acquire_attachment(attach.binding.target.clone())
            .await
            .map_err(stale)?;
        let selectable = attach
            .permissions
            .contains(&ViewerPermission::CaptureElement);
        if selectable
            && attach.permissions != [ViewerPermission::Frames, ViewerPermission::CaptureElement]
        {
            return Err(stale(
                "element selection requires the read-only preview permissions",
            ));
        }
        let frames = if !selectable && attach.permissions.contains(&ViewerPermission::Frames) {
            Some(owner.subscribe_latest(target).map_err(stale)?)
        } else {
            None
        };
        let control = if let Some(control) = owner.target_control(target).filter(|c| c.is_live()) {
            let state = control.snapshot();
            if state.resource_id != attach.resource_id || state.binding != attach.binding {
                return Err(stale(
                    "target already has a different viewer control binding",
                ));
            }
            control
        } else {
            let output = self.output.clone();
            owner
                .bind_control(
                    &attach.resource_id,
                    attach.binding.clone(),
                    ViewportCssPx {
                        width: 1280,
                        height: 800,
                    },
                    Arc::new(move |summary| output.emit(Event::Intervention { summary })),
                )
                .await
                .map_err(stale)?
        };
        let id = self
            .next
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |last| {
                last.checked_add(1)
            })
            .ok()
            .and_then(|last| NonZeroU64::new(last + 1))
            .ok_or_else(|| stale("viewer attachment IDs exhausted"))?;
        let lease = control
            .register_viewer(
                &id.to_string(),
                self.generation,
                attach.expires_at_ms,
                attach.permissions,
            )
            .map_err(|reason| stale(format!("viewer attachment refused: {reason:?}")))?;
        let ticket = ViewerAttachment {
            id,
            generation: self.generation,
            binding: attach.binding,
            document_epoch: attach.document_epoch,
        };
        let mut closed = lease.close_signal();
        let entry = Arc::new(Attachment {
            ticket: ticket.clone(),
            route,
            control,
            lease,
            stream: tokio::sync::Mutex::new(Some(stream)),
            selection: selectable.then(|| tokio::sync::Mutex::new(None)),
        });
        {
            let mut table = self
                .attachments
                .0
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            // Boundary/terminal sinks remove under this same lock. Publishing
            // here either sees the new epoch or precedes that removal.
            if !entry.current() {
                drop(table);
                let _ = entry.control.revoke(&entry.lease, InterventionEnd::Revoked);
                return Err(stale(
                    "viewer route changed while the attachment was opening",
                ));
            }
            table.insert(id, entry);
        }
        let viewers = Arc::downgrade(self);
        let watching = ticket.clone();
        tokio::spawn(async move {
            if !*closed.borrow() {
                let _ = closed.changed().await;
            }
            if let Some(viewers) = viewers.upgrade() {
                let _ = viewers.release(watching, InterventionEnd::Expired).await;
            }
        });
        if let Some(frames) = frames {
            let viewers = self.clone();
            let streaming = ticket.clone();
            tokio::spawn(async move { viewers.stream(streaming, frames).await });
        }
        Ok(ticket)
    }

    fn get(&self, ticket: &ViewerAttachment) -> Option<Arc<Attachment>> {
        self.attachments
            .0
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(&ticket.id)
            .filter(|entry| entry.ticket == *ticket)
            .cloned()
    }

    pub fn publish_state(&self, attachment: &ViewerAttachment) {
        if let Some(entry) = self.get(attachment).filter(|entry| entry.current()) {
            let _ = self.output.emit(Event::ViewerState {
                attachment: attachment.clone(),
                state: entry.control.snapshot(),
            });
        }
    }

    pub fn active(&self) -> bool {
        !self
            .attachments
            .0
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .is_empty()
    }

    pub async fn input(
        &self,
        manager: &ProfileManager,
        ticket: ViewerAttachment,
        input: ViewerInput,
    ) -> Result<ViewerInputReply, DispatchError> {
        let entry = self
            .get(&ticket)
            .filter(|entry| entry.current())
            .ok_or_else(|| stale("viewer attachment is stale"))?;
        let result = match input {
            ViewerInput::SelectFrame => {
                let selection = entry
                    .selection
                    .as_ref()
                    .ok_or_else(|| stale("selection permission required"))?;
                let mut frozen = selection.lock().await;
                let owner = entry.route.owner();
                let frame = owner
                    .freeze_selection(&ticket.binding.target.target_id, ticket.document_epoch)
                    .await
                    .map_err(stale)?;
                if !entry.current() {
                    return Err(stale("viewer attachment is stale"));
                }
                let state = entry.control.snapshot();
                let seq = frozen
                    .as_ref()
                    .map_or(Some(1), |(header, _)| header.seq.checked_add(1))
                    .ok_or_else(|| stale("selection frame IDs exhausted"))?;
                let header = ViewerWsFrameHeader {
                    version: 1,
                    resource_id: state.resource_id,
                    binding: state.binding,
                    connection_epoch: state.connection_epoch,
                    stream_epoch: ticket.id.get(),
                    seq,
                    captured_at_ms: chrono::Utc::now().timestamp_millis(),
                    viewport_css_px: frame.viewport.clone(),
                    content_type: "image/jpeg".into(),
                };
                let reply = ViewerFrame {
                    attachment: ticket.clone(),
                    header: header.clone(),
                    jpeg: frame.jpeg.clone(),
                };
                *frozen = Some((header, frame));
                ViewerInputReply::SelectionFrame { frame: reply }
            }
            ViewerInput::CaptureElement { request } => {
                let selection = entry
                    .selection
                    .as_ref()
                    .ok_or_else(|| stale("selection permission required"))?;
                let frozen = selection.lock().await;
                let (_, frame) = frozen
                    .as_ref()
                    .filter(|(header, _)| request.matches_frame(header))
                    .ok_or_else(|| stale("selection point or frame is stale"))?;
                let result = entry
                    .route
                    .owner()
                    .capture_selection(
                        &ticket.binding.target.target_id,
                        ticket.document_epoch,
                        frame,
                        &request,
                    )
                    .await
                    .map_err(stale)?;
                if !entry.current() {
                    return Err(stale("viewer attachment is stale"));
                }
                ViewerInputReply::CapturedElement { result }
            }
            ViewerInput::Take { request } => ViewerInputReply::Control {
                result: entry.control.take(&entry.lease, request).await,
            },
            ViewerInput::Cede { request } => ViewerInputReply::Control {
                result: entry.control.cede(&entry.lease, request).await,
            },
            ViewerInput::Input { input } => {
                let seq = input.seq;
                let result = match entry.control.queue_input(&entry.lease, input) {
                    Ok(queued) => {
                        entry
                            .control
                            .dispatch_prepared(queued, |admission| async {
                                if let HumanInputEvent::Navigate { url } = admission.event() {
                                    manager.check_navigation(url).await.map_err(|error| {
                                        BrowserError::ActionFailed(format!(
                                            "viewer navigation denied: {error}"
                                        ))
                                    })?;
                                }
                                entry
                                    .route
                                    .owner()
                                    .dispatch_routed_human_input(
                                        &entry.route,
                                        ticket.document_epoch,
                                        admission,
                                    )
                                    .await
                            })
                            .await?
                    }
                    Err(reason) => HumanInputResult {
                        seq,
                        accepted: false,
                        reason: Some(reason),
                    },
                };
                ViewerInputReply::Input { result }
            }
        };
        self.publish_state(&ticket);
        Ok(result)
    }

    pub async fn release(
        &self,
        ticket: ViewerAttachment,
        reason: InterventionEnd,
    ) -> Result<(), DispatchError> {
        let entry = {
            let mut table = self
                .attachments
                .0
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if !table
                .get(&ticket.id)
                .is_some_and(|entry| entry.ticket == ticket)
            {
                return Ok(());
            }
            table.remove(&ticket.id)
        };
        if let Some(entry) = entry {
            entry.control.revoke(&entry.lease, reason.clone())?;
            // All viewers of this control subscribe to the same event stream.
            // Publish once through a remaining ticket, regardless of viewer count.
            let sibling = self
                .attachments
                .0
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .values()
                .find(|other| Arc::ptr_eq(&other.control, &entry.control) && !other.lease.closed())
                .map(|other| other.ticket.clone());
            if let Some(sibling) = sibling {
                self.publish_state(&sibling);
            }
            if let Some(lease) = entry.stream.lock().await.take() {
                lease.release().await;
            }
            self.output.emit(Event::ViewerReleased {
                attachment: ticket,
                reason,
            })?;
        }
        Ok(())
    }

    pub async fn close(&self) {
        let tickets: Vec<_> = self
            .attachments
            .0
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .values()
            .map(|entry| entry.ticket.clone())
            .collect();
        for ticket in tickets {
            let _ = self.release(ticket, InterventionEnd::EngineExited).await;
        }
    }

    pub fn frame_current(&self, frame: &ViewerFrame) -> bool {
        self.get(&frame.attachment)
            .is_some_and(|entry| entry.current())
    }

    async fn stream(&self, ticket: ViewerAttachment, mut frames: LatestFrameReceiver) {
        let Some(mut closed) = self.get(&ticket).map(|entry| entry.lease.close_signal()) else {
            return;
        };
        loop {
            let frame = tokio::select! {
                _ = closed.changed() => return,
                frame = frames.next() => frame,
            };
            let Some(frame) = frame else { return };
            let Some(entry) = self.get(&ticket).filter(|entry| entry.current()) else {
                return;
            };
            if frame.content_gen != ticket.document_epoch {
                return;
            }
            let state = entry.control.snapshot();
            let header = ViewerWsFrameHeader {
                version: 1,
                resource_id: state.resource_id,
                binding: state.binding,
                connection_epoch: state.connection_epoch,
                stream_epoch: frame.epoch,
                seq: frame.seq,
                captured_at_ms: chrono::Utc::now().timestamp_millis(),
                viewport_css_px: state.viewport_css_px,
                content_type: "image/jpeg".into(),
            };
            let _ = self.bulk.try_send(BulkMessage::Frame {
                frame: ViewerFrame {
                    attachment: ticket.clone(),
                    header,
                    jpeg: frame.data.to_vec(),
                },
            });
        }
    }
}

fn stale(error: impl std::fmt::Display) -> DispatchError {
    DispatchError::rejected(
        FailureKind::StaleViewer,
        io::Error::new(io::ErrorKind::InvalidInput, error.to_string()),
    )
}
