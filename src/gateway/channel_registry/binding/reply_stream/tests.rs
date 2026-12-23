use super::*;
use crate::capability::ownership::{OwnershipTree, VisibilityScope};
use crate::gateway::channel::{
    Attachment, Channel, ChannelCapabilities, ChannelInfo, ChannelResult, ChannelState,
    ChannelStatus, ConversationId, MessageId, OutboundMessage, SendOperation, SendResult,
};
use crate::gateway::channel_registry::binding::ChannelInitialState;
use crate::gateway::channel_registry::test_support::lifecycle_contract;
use crate::gateway::event_emitter::{EventEmitError, EventEmitter, RunSummary, StreamEvent};
use crate::gateway::inbound_context::ReplyRoute;
use crate::gateway::media::PendingMedia;
use crate::gateway::reply_emitter::{ReplyEmitter, ReplyEmitterConfig};
use std::sync::Mutex;
use std::time::Duration;

#[derive(Debug, PartialEq, Eq)]
enum Effect {
    Open(BoundReplyTarget),
    Snapshot(String),
    Settle(String),
    Send { text: String, attachments: usize },
}

struct RecordingTransport {
    effects: Mutex<Vec<Effect>>,
    settlement: StreamSettlement,
    ordinary_indeterminate: std::sync::atomic::AtomicBool,
}

impl RecordingTransport {
    fn new(text: StreamTextOutcome, cleanup: StreamCleanupOutcome) -> Arc<Self> {
        Arc::new(Self {
            effects: Mutex::default(),
            settlement: StreamSettlement { text, cleanup },
            ordinary_indeterminate: std::sync::atomic::AtomicBool::new(false),
        })
    }

    fn make_ordinary_indeterminate(&self) {
        self.ordinary_indeterminate
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

#[async_trait]
impl ReplyStreamTransport for RecordingTransport {
    async fn open(&self, _id: &str, target: BoundReplyTarget) -> Result<(), ChannelError> {
        self.effects.lock().unwrap().push(Effect::Open(target));
        Ok(())
    }

    async fn snapshot(&self, _id: &str, text: String) -> Result<(), ChannelError> {
        self.effects.lock().unwrap().push(Effect::Snapshot(text));
        Ok(())
    }

    async fn settle(&self, _id: &str, text: String) -> StreamSettlement {
        self.effects.lock().unwrap().push(Effect::Settle(text));
        self.settlement
    }
}

struct RecordingChannel {
    info: ChannelInfo,
    state: ChannelState,
    transport: Arc<RecordingTransport>,
}

impl RecordingChannel {
    fn new(id: ChannelId, transport: Arc<RecordingTransport>) -> Self {
        Self {
            info: ChannelInfo {
                id,
                name: "Recording channel".into(),
                channel_type: "recording".into(),
                status: ChannelStatus::Disconnected,
                capabilities: ChannelCapabilities {
                    editing: true,
                    replies: true,
                    ..Default::default()
                },
            },
            state: ChannelState::new(8),
            transport,
        }
    }
}

#[async_trait]
impl Channel for RecordingChannel {
    fn info(&self) -> &ChannelInfo {
        &self.info
    }

    fn state(&self) -> &ChannelState {
        &self.state
    }

    async fn start(&mut self) -> ChannelResult<()> {
        Ok(())
    }

    async fn stop(&mut self) -> ChannelResult<()> {
        Ok(())
    }

    fn send(&self, message: OutboundMessage) -> SendOperation {
        let transport = self.transport.clone();
        Box::pin(async move {
            transport.effects.lock().unwrap().push(Effect::Send {
                text: message.text,
                attachments: message.attachments.len(),
            });
            if transport
                .ordinary_indeterminate
                .load(std::sync::atomic::Ordering::SeqCst)
            {
                return Err(ChannelError::DeliveryIndeterminate);
            }
            Ok(SendResult {
                message_id: MessageId::new("recorded"),
                timestamp: chrono::Utc::now(),
            })
        })
    }
}

async fn start(registry: &Arc<ChannelRegistry>, id: &ChannelId) -> BoundObservation {
    registry
        .start_bound_channel(id)
        .await
        .unwrap()
        .await
        .unwrap()
        .unwrap();
    let capture = registry.capture_bound_channel(id).await.unwrap();
    registry
        .resolve_bound_channel(capture, &VisibilityScope::default())
        .await
        .unwrap()
}

async fn registered(
    transport: Arc<RecordingTransport>,
) -> (
    Arc<ChannelRegistry>,
    Arc<OwnershipTree>,
    ChannelId,
    BoundObservation,
) {
    let registry = Arc::new(ChannelRegistry::new());
    let tree = Arc::new(OwnershipTree::new());
    let id = ChannelId::new("bound-reply");
    let channel = RecordingChannel::new(id.clone(), transport.clone());
    registry
        .register_bound_channel(
            Box::new(channel),
            lifecycle_contract()
                .with_reply_stream(transport)
                .with_ingress_authority(super::super::ingress::BoundIngressAuthority {
                    account: super::super::ingress::SelectedIngressAccount("account".into()),
                    route: super::super::ingress::IngressRouteCompatibility("route".into()),
                }),
            tree.clone(),
            ChannelInitialState::Cold,
        )
        .await
        .unwrap();
    let capture = registry.capture_bound_channel(&id).await.unwrap();
    tree.register(
        capture.descriptor.id.clone(),
        capture.descriptor.owner.clone(),
        capture.descriptor.lifetime,
        capture.descriptor.visibility.clone(),
    )
    .unwrap();
    let observation = start(&registry, &id).await;
    (registry, tree, id, observation)
}

fn target(id: &ChannelId) -> BoundReplyTarget {
    BoundReplyTarget {
        channel_id: id.clone(),
        conversation_id: "chat:thread".into(),
        reply_to: Some("thread".into()),
        inbound_message_id: Some("original".into()),
    }
}

#[tokio::test]
async fn bound_reply_stream_rejects_rotated_capture() {
    let original = RecordingTransport::new(
        StreamTextOutcome::CardConfirmed,
        StreamCleanupOutcome::Complete,
    );
    let (registry, tree, id, observation) = registered(original.clone()).await;
    let stream = registry
        .open_bound_reply_stream(observation.clone(), target(&id))
        .await
        .unwrap()
        .unwrap();
    stream.snapshot("before".into()).await.unwrap();

    let successor = RecordingTransport::new(
        StreamTextOutcome::CardConfirmed,
        StreamCleanupOutcome::Complete,
    );
    registry
        .replace_bound_channel(
            &id,
            Box::new(RecordingChannel::new(id.clone(), successor.clone())),
            lifecycle_contract().with_reply_stream(successor.clone()),
            tree,
            ChannelInitialState::Cold,
        )
        .await
        .unwrap();
    let current = start(&registry, &id).await;
    assert!(matches!(
        registry
            .open_bound_reply_stream(observation, target(&id))
            .await,
        Err(ChannelError::NotConnected(_))
    ));
    assert!(matches!(
        stream.snapshot("after".into()).await,
        Err(ChannelError::NotConnected(_))
    ));
    assert_eq!(
        stream.settle("after".into()).await.text,
        StreamTextOutcome::Stale
    );
    assert!(successor.effects.lock().unwrap().is_empty());
    assert_eq!(
        *original.effects.lock().unwrap(),
        [Effect::Open(target(&id)), Effect::Snapshot("before".into())]
    );

    let new_stream = registry
        .open_bound_reply_stream(current, target(&id))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        new_stream.settle("current".into()).await.text,
        StreamTextOutcome::CardConfirmed
    );
    assert_eq!(
        *successor.effects.lock().unwrap(),
        [Effect::Open(target(&id)), Effect::Settle("current".into())]
    );
}

#[tokio::test]
async fn bound_reply_stream_idle_does_not_block_retirement() {
    let transport = RecordingTransport::new(
        StreamTextOutcome::CardConfirmed,
        StreamCleanupOutcome::Complete,
    );
    let (registry, _tree, id, observation) = registered(transport.clone()).await;
    let stream = registry
        .open_bound_reply_stream(observation, target(&id))
        .await
        .unwrap()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(1), registry.stop_channel(&id))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        stream.settle("too late".into()).await,
        StreamSettlement {
            text: StreamTextOutcome::Stale,
            cleanup: StreamCleanupOutcome::Stale,
        }
    );
    assert_eq!(
        *transport.effects.lock().unwrap(),
        [Effect::Open(target(&id))]
    );
}

async fn emit_terminal(
    transport: Arc<RecordingTransport>,
    voice_hint: bool,
    failed: bool,
) -> (ChannelId, Result<(), EventEmitError>) {
    let (registry, _tree, id, observation) = registered(transport).await;
    let media = PendingMedia::default();
    media.lock().await.push(Attachment {
        id: "media".into(),
        mime_type: "image/png".into(),
        filename: None,
        size: Some(1),
        url: None,
        path: None,
        data: Some(vec![1]),
        is_voice_note: false,
        is_video_note: false,
    });
    let emitter = ReplyEmitter::with_config(
        registry,
        ReplyRoute::new(id.clone(), ConversationId::new("chat:thread"))
            .with_reply_to(MessageId::new("thread"))
            .with_inbound_message_id(MessageId::new("original")),
        "test-bound-reply".into(),
        ReplyEmitterConfig {
            stream_enabled: true,
            voice_reply_hint: voice_hint,
            ..Default::default()
        },
        media.clone(),
    )
    .with_bound_observation(observation);
    for (index, delta) in ["part", "ial"].into_iter().enumerate() {
        emitter
            .emit(StreamEvent::ResponseChunk {
                run_id: "test-bound-reply".into(),
                seq: index as u64,
                delta: delta.into(),
                full_text: String::new(),
                chunk_index: index as u32,
                is_final: false,
                is_intermediate: false,
            })
            .await
            .unwrap();
    }
    let terminal = if failed {
        StreamEvent::RunError {
            run_id: "test-bound-reply".into(),
            seq: 2,
            error: "injected failure".into(),
            receipt: Default::default(),
            error_code: None,
            session_key: None,
        }
    } else {
        StreamEvent::RunComplete {
            run_id: "test-bound-reply".into(),
            seq: 2,
            summary: RunSummary::default(),
            total_duration_ms: 0,
        }
    };
    let result = emitter.emit(terminal.clone()).await;
    if !failed {
        emitter.emit(terminal).await.unwrap();
    }
    assert!(media.lock().await.is_empty());
    (id, result)
}

async fn emit_reply(transport: Arc<RecordingTransport>) -> (ChannelId, Result<(), EventEmitError>) {
    emit_terminal(transport, false, false).await
}

#[tokio::test]
async fn bound_reply_run_error_does_not_resend_text_after_unknown_settlement() {
    let transport = RecordingTransport::new(
        StreamTextOutcome::UnknownOutcome,
        StreamCleanupOutcome::Complete,
    );
    transport.make_ordinary_indeterminate();
    let (id, result) = emit_terminal(transport.clone(), false, true).await;

    assert!(matches!(
        result,
        Err(EventEmitError::Delivery(
            ChannelError::DeliveryIndeterminate
        ))
    ));
    let effects = transport.effects.lock().unwrap();
    assert_eq!(
        effects
            .iter()
            .filter(|effect| matches!(effect, Effect::Send { attachments: 1, .. }))
            .count(),
        1,
        "the independent media attachment is attempted once"
    );
    assert!(
        !effects.iter().any(|effect| matches!(
            effect,
            Effect::Send { text, .. } if !text.is_empty()
        )),
        "unknown text settlement must not trigger an ordinary text send"
    );
    assert!(effects.contains(&Effect::Settle("partial".into())));
    assert!(id.as_str() == "bound-reply");
}

#[tokio::test]
async fn bound_reply_voice_fallback_propagates_indeterminate_result_after_media_cleanup() {
    let transport = RecordingTransport::new(
        StreamTextOutcome::CardAbsent,
        StreamCleanupOutcome::NotRequired,
    );
    transport.make_ordinary_indeterminate();
    let (_, result) = emit_terminal(transport.clone(), true, false).await;

    assert!(matches!(
        result,
        Err(EventEmitError::Delivery(
            ChannelError::DeliveryIndeterminate
        ))
    ));
    let effects = transport.effects.lock().unwrap();
    assert_eq!(
        effects
            .iter()
            .filter(|effect| matches!(effect, Effect::Send { text, attachments: 0 } if text == "partial"))
            .count(),
        1,
        "the Bound voice fallback text is attempted exactly once"
    );
    assert_eq!(
        effects
            .iter()
            .filter(|effect| matches!(effect, Effect::Send { attachments: 1, .. }))
            .count(),
        1,
        "media cleanup still runs after the indeterminate text result"
    );
}

#[tokio::test]
async fn bound_reply_settlement_cleanup_error_does_not_resend_text() {
    let transport = RecordingTransport::new(
        StreamTextOutcome::CardConfirmed,
        StreamCleanupOutcome::Failed,
    );
    let (id, result) = emit_reply(transport.clone()).await;
    result.unwrap();
    assert_eq!(
        *transport.effects.lock().unwrap(),
        [
            Effect::Open(target(&id)),
            Effect::Snapshot("part".into()),
            Effect::Snapshot("partial".into()),
            Effect::Settle("partial".into()),
            Effect::Send {
                text: String::new(),
                attachments: 1
            },
        ]
    );
}

#[tokio::test]
async fn bound_reply_settlement_only_retries_definitely_unsent_text() {
    for outcome in [
        StreamTextOutcome::CardAbsent,
        StreamTextOutcome::CardIncomplete,
        StreamTextOutcome::UnknownOutcome,
    ] {
        let transport = RecordingTransport::new(outcome, StreamCleanupOutcome::Complete);
        let (_, result) = emit_reply(transport.clone()).await;
        let mut expected = vec![Effect::Settle("partial".into())];
        if outcome == StreamTextOutcome::UnknownOutcome {
            assert!(matches!(
                result,
                Err(EventEmitError::Delivery(
                    ChannelError::DeliveryIndeterminate
                ))
            ));
        } else {
            result.unwrap();
            expected.push(Effect::Send {
                text: "partial".into(),
                attachments: 0,
            });
        }
        expected.push(Effect::Send {
            text: String::new(),
            attachments: 1,
        });
        assert_eq!(&transport.effects.lock().unwrap()[3..], expected.as_slice());
    }
}

#[tokio::test]
async fn bound_receipt_withdrawal_fences_ordinary_and_stream_effect_admissions() {
    use super::super::ingress::IngressAdmission;
    use super::super::BOUND_ROUTE_ADMISSION_BARRIER;
    use crate::gateway::channel::{InboundMessage, UserId};
    use crate::gateway::channel_registry::BoundSendMode;
    use crate::gateway::inbound_router::{ChannelConfig, DmPolicy, InboundMessageRouter};
    use crate::gateway::pairing_store::{PairingStore, SqlitePairingStore};
    use crate::gateway::routing_config::RoutingConfig;
    use tokio::sync::Notify;

    let transport = RecordingTransport::new(
        StreamTextOutcome::CardConfirmed,
        StreamCleanupOutcome::Complete,
    );
    let (registry, _, id, observation) = registered(transport.clone()).await;
    let pairing = Arc::new(SqlitePairingStore::in_memory().unwrap());
    let users = Arc::new(crate::gateway::security::store::SecurityStore::in_memory().unwrap());
    users.ensure_bootstrap_owner().unwrap();
    let mut router =
        InboundMessageRouter::new(registry.clone(), pairing.clone(), RoutingConfig::default())
            .with_security_store(users);
    router.register_channel_config(
        id.as_str(),
        ChannelConfig {
            dm_policy: DmPolicy::Pairing,
            ..Default::default()
        },
    );
    let router = Arc::new(router);
    let mut inbox = registry.open_bound_inbox(&router).await;
    let approve = || async {
        let (code, _) = pairing
            .upsert(id.as_str(), "user", Default::default())
            .await
            .unwrap();
        pairing.approve(id.as_str(), &code, None).await.unwrap();
    };
    let accept = |key| {
        registry.admit_bound_ingress(
            &observation,
            InboundMessage {
                id: MessageId::new(key),
                channel_id: id.clone(),
                conversation_id: ConversationId::new("chat"),
                sender_id: UserId::new("user"),
                sender_name: None,
                text: "hello".into(),
                attachments: Vec::new(),
                timestamp: chrono::Utc::now(),
                reply_to: None,
                is_group: false,
                raw: None,
                metadata: Vec::new(),
            },
        )
    };
    let ordinary = |receipt| {
        registry.send_receipt_reported(
            &id,
            OutboundMessage::text("chat", "ordinary"),
            receipt,
            BoundSendMode::Ordinary,
        )
    };

    approve().await;
    assert_eq!(accept("first").await, IngressAdmission::Accepted);
    let first = inbox.try_recv().unwrap().receipt;
    let old = registry
        .open_receipt_reply_stream(first.clone())
        .await
        .unwrap()
        .unwrap();
    old.snapshot("before withdrawal".into()).await.unwrap();
    assert!(ordinary(first.clone()).await.result.is_ok());
    let healthy_effects = transport.effects.lock().unwrap().len();
    assert_eq!(healthy_effects, 3);

    let captured = Arc::new(Notify::new());
    let resume = Arc::new(Notify::new());
    let pending_send = BOUND_ROUTE_ADMISSION_BARRIER
        .scope((captured.clone(), resume.clone()), ordinary(first.clone()));
    let revoke = async {
        captured.notified().await;
        pairing.revoke(id.as_str(), "user").await.unwrap();
        resume.notify_one();
    };
    let (report, ()) = tokio::time::timeout(Duration::from_secs(3), async {
        tokio::join!(pending_send, revoke)
    })
    .await
    .unwrap();
    assert!(matches!(report.result, Err(ChannelError::ConfigError(_))));
    assert!(first.cancellation.is_cancelled());
    assert!(old.snapshot("after withdrawal".into()).await.is_err());
    assert_eq!(
        old.settle("after withdrawal".into()).await.text,
        StreamTextOutcome::Stale
    );
    assert!(registry
        .open_receipt_reply_stream(first.clone())
        .await
        .is_err());
    assert_eq!(transport.effects.lock().unwrap().len(), healthy_effects);

    approve().await;
    assert_eq!(accept("second").await, IngressAdmission::Accepted);
    let current = inbox.try_recv().unwrap().receipt;
    assert!(!first.is_live());
    assert!(ordinary(current.clone()).await.result.is_ok());
    let new = registry
        .open_receipt_reply_stream(current.clone())
        .await
        .unwrap()
        .unwrap();
    new.snapshot("current snapshot".into()).await.unwrap();
    assert_eq!(
        new.settle("current settlement".into()).await.text,
        StreamTextOutcome::CardConfirmed
    );
    assert_eq!(transport.effects.lock().unwrap().len(), healthy_effects + 4);
}
