use super::*;
use crate::capability::ownership::{OwnershipTree, VisibilityScope};
use crate::capability::provider::ProviderState;
use crate::gateway::channel::{
    Channel, ChannelError, ChannelInfo, ChannelResult, ChannelState, ChannelStatus, ConversationId,
    InboundMessageSender, MessageId, OutboundMessage, SendOperation, SendResult, UserId,
};
use crate::gateway::channel_registry::{
    binding::ChannelInitialState, test_support::lifecycle_contract,
};
use crate::gateway::inbound_router::{ChannelConfig, DmPolicy};
use crate::gateway::pairing_store::SqlitePairingStore;
use crate::gateway::routing_config::RoutingConfig;
use crate::gateway::session_store::file_backend::{FileSessionStore, FileSessionStoreConfig};
use tokio::sync::watch;

struct TestTransport {
    info: ChannelInfo,
    state: ChannelState,
    exit: watch::Receiver<bool>,
    sends: mpsc::UnboundedSender<OutboundMessage>,
    outcome: Arc<std::sync::Mutex<OutboxTestOutcome>>,
}

struct TestPeer {
    push: InboundMessageSender,
    exit: watch::Sender<bool>,
    sends: mpsc::UnboundedReceiver<OutboundMessage>,
    outcome: Arc<std::sync::Mutex<OutboxTestOutcome>>,
}

impl TestTransport {
    fn pair(id: &str) -> (Box<Self>, TestPeer) {
        let state = ChannelState::new(16);
        let push = state.sender();
        let (exit, exit_rx) = watch::channel(false);
        let (sends, send_rx) = mpsc::unbounded_channel();
        let outcome = Arc::new(std::sync::Mutex::new(OutboxTestOutcome::Success));
        let channel = Box::new(Self {
            info: ChannelInfo {
                id: ChannelId::new(id),
                name: id.into(),
                channel_type: "feishu".into(),
                status: ChannelStatus::Disconnected,
                capabilities: Default::default(),
            },
            state,
            exit: exit_rx,
            sends,
            outcome: outcome.clone(),
        });
        (
            channel,
            TestPeer {
                push,
                exit,
                sends: send_rx,
                outcome,
            },
        )
    }
}

#[async_trait::async_trait]
impl Channel for TestTransport {
    fn info(&self) -> &ChannelInfo {
        &self.info
    }
    fn state(&self) -> &ChannelState {
        &self.state
    }
    fn transport_exit(&self) -> Option<watch::Receiver<bool>> {
        Some(self.exit.clone())
    }
    async fn start(&mut self) -> ChannelResult<()> {
        self.state.set_status(ChannelStatus::Connected).await;
        Ok(())
    }
    async fn stop(&mut self) -> ChannelResult<()> {
        self.state.set_status(ChannelStatus::Disconnected).await;
        Ok(())
    }
    fn send(&self, message: OutboundMessage) -> SendOperation {
        let sends = self.sends.clone();
        let outcome = *self.outcome.lock().unwrap();
        Box::pin(async move {
            sends.send(message).unwrap();
            match outcome {
                OutboxTestOutcome::RateLimited => {
                    return Err(ChannelError::RateLimited {
                        retry_after_secs: 0,
                    });
                }
                OutboxTestOutcome::Eof => {
                    return Err(ChannelError::Internal("IPC EOF after acceptance".into()));
                }
                OutboxTestOutcome::Success => {}
            }
            Ok(SendResult {
                message_id: MessageId::new("sent"),
                timestamp: chrono::Utc::now(),
            })
        })
    }
}

fn contract() -> super::super::ChannelLifecycleContract {
    lifecycle_contract().with_ingress_authority(BoundIngressAuthority {
        account: SelectedIngressAccount("account".into()),
        route: IngressRouteCompatibility("route".into()),
    })
}

fn event(id: &ChannelId, key: impl Into<String>, text: &str) -> InboundMessage {
    InboundMessage {
        id: MessageId::new(key),
        channel_id: id.clone(),
        conversation_id: ConversationId::new("chat"),
        sender_id: UserId::new("user"),
        sender_name: None,
        text: text.into(),
        attachments: Vec::new(),
        timestamp: chrono::Utc::now(),
        reply_to: None,
        is_group: false,
        raw: None,
        metadata: Vec::new(),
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
    registry
        .resolve_bound_channel(
            registry.capture_bound_channel(id).await.unwrap(),
            &VisibilityScope::default(),
        )
        .await
        .unwrap()
}

async fn register(
    registry: &Arc<ChannelRegistry>,
    tree: &Arc<OwnershipTree>,
    name: &str,
) -> (ChannelId, TestPeer) {
    let (transport, peer) = TestTransport::pair(name);
    let id = registry
        .register_bound_channel(
            transport,
            contract(),
            tree.clone(),
            ChannelInitialState::Cold,
        )
        .await
        .unwrap();
    let capture = registry.capture_bound_channel(&id).await.unwrap();
    let descriptor = capture.descriptor;
    tree.register(
        descriptor.id,
        descriptor.owner,
        descriptor.lifetime,
        descriptor.visibility,
    )
    .unwrap();
    (id, peer)
}

fn router(
    registry: Arc<ChannelRegistry>,
    id: &ChannelId,
    dm_policy: DmPolicy,
) -> InboundMessageRouter {
    let mut router = InboundMessageRouter::new(
        registry,
        Arc::new(SqlitePairingStore::in_memory().unwrap()),
        RoutingConfig::default(),
    );
    router.register_channel_config(
        id.as_str(),
        ChannelConfig {
            dm_policy,
            ..Default::default()
        },
    );
    router
}

#[tokio::test]
async fn shell_channel_rechecks_source_while_ordinary_replies_keep_lineage() {
    use crate::gateway::channel_policy::ChannelPolicyProjection;
    use crate::gateway::pairing_store::PairingStore;
    let store_queue = Arc::new(DeliveryStore::open_in_memory(outbox_config()).unwrap());
    let registry = Arc::new(ChannelRegistry::new().with_delivery_store(store_queue.clone()));
    let tree = Arc::new(OwnershipTree::new());
    let (id, peer) = register(&registry, &tree, "shell-source").await;
    let mut peers = vec![peer];
    let pairing = Arc::new(SqlitePairingStore::in_memory().unwrap());
    let users = Arc::new(crate::gateway::security::store::SecurityStore::in_memory().unwrap());
    users.ensure_bootstrap_owner().unwrap();
    let policy = Arc::new(ChannelPolicyProjection::default());
    let config = ChannelConfig {
        dm_policy: DmPolicy::Open,
        ..Default::default()
    };
    policy.set_config(id.as_str(), config.clone());
    use crate::gateway::execution_engine::shell_authority::ShellIngress;
    use crate::gateway::session_store::{
        file_backend::{FileSessionStore, FileSessionStoreConfig},
        SessionStore,
    };
    use crate::sandbox::context::{with_shell_submission, SHELL_SUBMISSION};
    let scratch = tempfile::tempdir().unwrap();
    let store = Arc::new(
        FileSessionStore::new(FileSessionStoreConfig {
            base_dir: scratch.path().join("sessions"),
            ..Default::default()
        })
        .unwrap(),
    );
    let agents = Arc::new(AgentRegistry::new());
    agents
        .register(
            AgentInstance::new(
                AgentInstanceConfig {
                    agent_id: "main".into(),
                    workspace: scratch.path().join("workspace"),
                    agent_dir: scratch.path().join("agent"),
                    ..Default::default()
                },
                store.clone(),
            )
            .unwrap(),
        )
        .await;
    let agent = agents.get("main").await.unwrap();
    let mut worker =
        InboundMessageRouter::new(registry.clone(), pairing.clone(), RoutingConfig::default())
            .with_channel_policy(policy.clone())
            .with_security_store(users);
    worker.agent_registry = Some(agents);
    let worker = Arc::new(worker);
    let mut inbox = registry.open_bound_inbox(&worker).await;
    let old = start(&registry, &id).await;
    let (code, _) = pairing
        .upsert(id.as_str(), "user", Default::default())
        .await
        .unwrap();
    pairing.approve(id.as_str(), &code, None).await.unwrap();
    let mut published = 0;
    for (n, mutation) in ["policy", "replace", "revoke", "stop"]
        .into_iter()
        .enumerate()
    {
        let observation = registry
            .resolve_bound_channel(
                registry.capture_bound_channel(&id).await.unwrap(),
                &VisibilityScope::default(),
            )
            .await
            .unwrap();
        assert_eq!(
            registry
                .admit_bound_ingress(&observation, event(&id, n.to_string(), "query"))
                .await,
            IngressAdmission::Accepted
        );
        let receipt = inbox.try_recv().unwrap().receipt;
        let BoundRoute::Authorized(context) = receipt.route.as_ref() else {
            panic!()
        };
        let session = &context.session_key;
        store.get_or_create(session).await.unwrap();
        let (meta, pin) = store.capture_channel_shell_session(session).await.unwrap();
        assert_eq!(meta.agent_id, agent.id());
        let source =
            crate::gateway::inbound_router::with_ingress_receipt(Some(receipt.clone()), async {
                ShellIngress::capture_for_test(&agent, session, &registry, pin).unwrap()
            })
            .await;
        let mut publish = || {
            SHELL_SUBMISSION.sync_scope(Some(source.clone()), || {
                with_shell_submission(|| published += 1)
            })
        };
        assert!(receipt.shell_delivery().is_none());
        assert_eq!(source.bind_replies(), Some(()));
        assert_eq!(source.bind_replies(), Some(()));
        assert_eq!(publish(), Some(()));
        let answer = |text: &'static str| {
            registry.send_receipt_reported(
                &id,
                OutboundMessage::text("chat", text),
                receipt.clone(),
                BoundSendMode::Ordinary,
            )
        };
        let current = answer("tool summary").await;
        assert!(current.result.is_ok(), "{mutation}: {:?}", current.result);
        assert_eq!(
            peers.last_mut().unwrap().sends.try_recv().unwrap().text,
            "tool summary"
        );
        use crate::gateway::event_emitter::{
            origin_fanout::OriginFanoutEmitter, CollectingEventEmitter, EventEmitter, RunSummary,
            StreamEvent,
        };
        let delivery = crate::event::global_bus::LiveDelivery::new(source.clone());
        let emitter = if mutation == "replace" {
            use crate::event::{AlephEvent, GlobalBus, ProcessCompletionEvent};
            let bus = GlobalBus::new();
            let mut events = bus.subscribe_broadcast();
            bus.broadcast_guarded(
                agent.id(),
                &session.to_key_string(),
                AlephEvent::ProcessCompleted(ProcessCompletionEvent {
                    process_id: 1,
                    command: "true".into(),
                    exit_code: 0,
                    success: true,
                    output_tail: String::new(),
                    output_truncated: false,
                }),
                Some(source.clone()),
            )
            .await;
            let done = events.try_recv().unwrap();
            let emitter = done
                .delivery_scope(async {
                    OriginFanoutEmitter::new(
                        Arc::new(CollectingEventEmitter::new()),
                        registry.clone(),
                        id.as_str(),
                        "chat",
                    )
                })
                .await;
            Some(emitter)
        } else {
            None
        };
        let finish = |text: &str| StreamEvent::RunComplete {
            run_id: "r1".into(),
            seq: 0,
            summary: RunSummary {
                final_response: Some(text.into()),
                ..Default::default()
            },
            total_duration_ms: 0,
        };
        if let Some(emitter) = &emitter {
            emitter
                .emit(StreamEvent::RunAccepted {
                    run_id: "r1".into(),
                    session_key: "agent:current:main".into(),
                    accepted_at: String::new(),
                })
                .await
                .unwrap();
            emitter.emit(finish("current")).await.unwrap();
        } else {
            let report = registry
                .send_guarded_reported(&id, OutboundMessage::text("chat", "current"), &delivery)
                .await;
            assert!(report.result.is_ok(), "{mutation}: {:?}", report.result);
        }
        let peer = peers.last_mut().unwrap();
        assert_eq!(peer.sends.try_recv().unwrap().text, "current");
        if mutation == "policy" {
            *peer.outcome.lock().unwrap() = OutboxTestOutcome::RateLimited;
        }
        let captured = Arc::new(tokio::sync::Notify::new());
        let resume = Arc::new(tokio::sync::Notify::new());
        let send_registry = registry.clone();
        let send_channel = id.clone();
        let send = tokio::spawn(super::super::BOUND_ROUTE_ADMISSION_BARRIER.scope(
            (captured.clone(), resume.clone()),
            async move {
                send_registry
                    .send_guarded_reported(
                        &send_channel,
                        OutboundMessage::text("chat", "stale"),
                        &delivery,
                    )
                    .await
            },
        ));
        tokio::time::timeout(Duration::from_secs(2), captured.notified())
            .await
            .unwrap();
        if mutation == "policy" {
            // Let a definitely rejected first attempt reach the adapter. Revoke
            // after the retry has been scheduled but before its transport call.
            resume.notify_one();
            tokio::time::timeout(Duration::from_secs(2), captured.notified())
                .await
                .unwrap();
            assert_eq!(peer.sends.try_recv().unwrap().text, "stale");
            *peer.outcome.lock().unwrap() = OutboxTestOutcome::Success;
        }
        let mut wrong = context.session_key.clone();
        match &mut wrong {
            crate::gateway::router::SessionKey::Main { epoch, .. }
            | crate::gateway::router::SessionKey::DirectMessage { epoch, .. } => *epoch += 1,
            _ => panic!(),
        }
        assert!(registry
            .with_shell_ingress(&receipt, &wrong, |_| panic!())
            .is_none());
        match mutation {
            "policy" => {
                policy.set_config(
                    id.as_str(),
                    ChannelConfig {
                        dm_policy: DmPolicy::Disabled,
                        ..config.clone()
                    },
                );
                policy.set_config(id.as_str(), config.clone());
                assert!(receipt.is_live());
            }
            "replace" => {
                let (replacement, peer) = TestTransport::pair(id.as_str());
                registry
                    .replace_bound_channel(
                        &id,
                        replacement,
                        contract(),
                        tree.clone(),
                        ChannelInitialState::Cold,
                    )
                    .await
                    .unwrap();
                let next = start(&registry, &id).await;
                assert!(!next.same_registration(&old));
                assert!(receipt.is_live());
                peers.push(peer);
            }
            "revoke" => {
                pairing.revoke(id.as_str(), "user").await.unwrap();
                let (code, _) = pairing
                    .upsert(id.as_str(), "user", Default::default())
                    .await
                    .unwrap();
                pairing.approve(id.as_str(), &code, None).await.unwrap();
            }
            _ => registry.close_channel_admission().await,
        }
        assert_eq!(publish(), None, "{mutation}");
        resume.notify_one();
        let rejected = send.await.unwrap();
        assert!(rejected.result.is_err(), "{mutation}");
        assert_eq!(rejected.queue, QueueDisposition::NotQueueable, "{mutation}");
        let withheld = answer("retired summary").await;
        assert!(withheld.result.is_err(), "{mutation}");
        assert_eq!(withheld.queue, QueueDisposition::NotQueueable);
        if let Some(emitter) = emitter {
            emitter.emit(finish("retired completion")).await.unwrap();
        }
        assert!(
            peers.iter_mut().all(|peer| peer.sends.try_recv().is_err()),
            "{mutation}"
        );
        assert!(store_queue.is_empty(), "{mutation}");
    }
    assert_eq!(published, 4);
}

fn file_session_store(sessions: &std::path::Path) -> Arc<FileSessionStore> {
    Arc::new(
        FileSessionStore::new(FileSessionStoreConfig {
            base_dir: sessions.to_owned(),
            ..Default::default()
        })
        .unwrap(),
    )
}

#[tokio::test]
async fn bound_ingress_retries_epoch_lookup_before_accepting_once() {
    let tmp = tempfile::tempdir().unwrap();
    let sessions = tmp.path().join("sessions");
    let offline = tmp.path().join("offline");
    let registry = Arc::new(ChannelRegistry::new());
    let (id, _peer) = register(&registry, &Arc::new(OwnershipTree::new()), "epoch").await;
    let router = Arc::new(
        router(registry.clone(), &id, DmPolicy::Open)
            .with_session_store(file_session_store(&sessions)),
    );
    let mut inbox = registry.open_bound_inbox(&router).await;
    let observation = start(&registry, &id).await;
    let message = event(&id, "retry", "hello");

    std::fs::rename(&sessions, &offline).unwrap();
    assert_eq!(
        registry
            .admit_bound_ingress(&observation, message.clone())
            .await,
        IngressAdmission::Retryable
    );
    assert!(inbox.try_recv().is_err());

    std::fs::rename(&offline, &sessions).unwrap();
    assert_eq!(
        registry
            .admit_bound_ingress(&observation, message.clone())
            .await,
        IngressAdmission::Accepted
    );
    std::fs::rename(&sessions, &offline).unwrap();
    assert_eq!(
        registry.admit_bound_ingress(&observation, message).await,
        IngressAdmission::AlreadyAccepted
    );
    assert_eq!(inbox.try_recv().unwrap().message.id.as_str(), "retry");
    assert!(inbox.try_recv().is_err());
}

#[tokio::test]
async fn bound_ingress_ignores_disabled_dms_without_retry() {
    let registry = Arc::new(ChannelRegistry::new());
    let (id, _peer) = register(&registry, &Arc::new(OwnershipTree::new()), "disabled").await;
    let router = Arc::new(router(registry.clone(), &id, DmPolicy::Disabled));
    let mut inbox = registry.open_bound_inbox(&router).await;
    let observation = start(&registry, &id).await;
    assert_eq!(
        registry
            .admit_bound_ingress(&observation, event(&id, "denied", "hello"))
            .await,
        IngressAdmission::Ignored
    );
    assert!(inbox.try_recv().is_err());
}

#[tokio::test]
async fn bound_ingress_ignores_disabled_dms_when_epoch_lookup_fails() {
    let tmp = tempfile::tempdir().unwrap();
    let sessions = tmp.path().join("sessions");
    let registry = Arc::new(ChannelRegistry::new());
    let (id, _peer) = register(&registry, &Arc::new(OwnershipTree::new()), "disabled").await;
    let router = Arc::new(
        router(registry.clone(), &id, DmPolicy::Disabled)
            .with_session_store(file_session_store(&sessions)),
    );
    let mut inbox = registry.open_bound_inbox(&router).await;
    let observation = start(&registry, &id).await;
    std::fs::rename(&sessions, tmp.path().join("offline")).unwrap();
    assert_eq!(
        registry
            .admit_bound_ingress(&observation, event(&id, "denied", "hello"))
            .await,
        IngressAdmission::Ignored
    );
    assert!(inbox.try_recv().is_err());
}

#[tokio::test]
async fn bound_ingress_full_never_acknowledges() {
    let registry = Arc::new(ChannelRegistry::new());
    let (id, _peer) = register(&registry, &Arc::new(OwnershipTree::new()), "full").await;
    let router = Arc::new(router(registry.clone(), &id, DmPolicy::Open));
    let mut inbox = registry.open_bound_inbox(&router).await;
    let observation = start(&registry, &id).await;
    for n in 0..INBOX_CAPACITY {
        assert_eq!(
            registry
                .admit_bound_ingress(&observation, event(&id, n.to_string(), "hello"))
                .await,
            IngressAdmission::Accepted
        );
    }
    let overflow = event(&id, "overflow", "hello");
    assert_eq!(
        registry
            .admit_bound_ingress(&observation, overflow.clone())
            .await,
        IngressAdmission::Retryable
    );
    assert_eq!(inbox.try_recv().unwrap().message.id.as_str(), "0");
    assert_eq!(
        registry
            .admit_bound_ingress(&observation, overflow.clone())
            .await,
        IngressAdmission::Accepted
    );
    assert_eq!(
        registry.admit_bound_ingress(&observation, overflow).await,
        IngressAdmission::AlreadyAccepted
    );
    assert_eq!(
        (0..INBOX_CAPACITY)
            .filter(|_| inbox.try_recv().unwrap().message.id.as_str() == "overflow")
            .count(),
        1
    );
}

#[tokio::test]
async fn bound_ingress_duplicate_shares_successful_admission() {
    let registry = Arc::new(ChannelRegistry::new());
    let (id, mut peer) = register(&registry, &Arc::new(OwnershipTree::new()), "duplicates").await;
    let worker = Arc::new(router(registry.clone(), &id, DmPolicy::Pairing));
    let shutdown = CancellationToken::new();
    let task = worker
        .clone()
        .start_with_shutdown(shutdown.clone())
        .await
        .unwrap();
    let observation = start(&registry, &id).await;
    let message = event(&id, "stable", "hello");
    let admissions = tokio::join!(
        registry.admit_bound_ingress(&observation, message.clone()),
        registry.admit_bound_ingress(&observation, message)
    );
    assert_eq!(
        admissions,
        (
            IngressAdmission::Accepted,
            IngressAdmission::AlreadyAccepted
        )
    );
    assert!(
        tokio::time::timeout(Duration::from_secs(2), peer.sends.recv())
            .await
            .unwrap()
            .unwrap()
            .text
            .contains("Pairing code:")
    );
    shutdown.cancel();
    task.await.unwrap();
    assert!(peer.sends.try_recv().is_err());
}

#[tokio::test]
async fn bound_ingress_disable_then_enable_does_not_revive_receipt() {
    let registry = Arc::new(ChannelRegistry::new());
    let (id, mut peer) = register(&registry, &Arc::new(OwnershipTree::new()), "disable").await;
    let worker = Arc::new(router(registry.clone(), &id, DmPolicy::Pairing));
    let mut inbox = registry.open_bound_inbox(&worker).await;
    let observation = start(&registry, &id).await;
    assert_eq!(
        registry
            .admit_bound_ingress(&observation, event(&id, "old", "hello"))
            .await,
        IngressAdmission::Accepted
    );
    registry
        .stop_bound_channel(&id)
        .await
        .unwrap()
        .await
        .unwrap()
        .unwrap();
    let fresh = start(&registry, &id).await;
    let accepted = inbox.try_recv().unwrap();
    assert!(accepted.receipt.cancellation.is_cancelled());
    worker.dispatch_bound(accepted).await;
    assert!(peer.sends.try_recv().is_err());
    assert_eq!(
        registry
            .admit_bound_ingress(&fresh, event(&id, "new", "hello"))
            .await,
        IngressAdmission::Accepted
    );
    worker.dispatch_bound(inbox.try_recv().unwrap()).await;
    assert!(peer
        .sends
        .try_recv()
        .unwrap()
        .text
        .contains("Pairing code:"));
}

#[tokio::test]
async fn bound_ingress_coalesces_only_compatible_reply_authority() {
    let registry = Arc::new(ChannelRegistry::new());
    let tree = Arc::new(OwnershipTree::new());
    let (id, mut old_peer) = register(&registry, &tree, "coalesce").await;
    let worker = Arc::new(
        router(registry.clone(), &id, DmPolicy::Open).with_coalescer(
            crate::gateway::coalescer::CoalescingConfig {
                max_fragments: 2,
                ..Default::default()
            },
        ),
    );
    let mut inbox = registry.open_bound_inbox(&worker).await;
    let old = start(&registry, &id).await;
    let old_message = event(&id, "old", "old text");
    assert_eq!(
        registry.admit_bound_ingress(&old, old_message).await,
        IngressAdmission::Accepted
    );
    assert!(worker.coalesce_bound(inbox.try_recv().unwrap()).is_empty());

    let (replacement, mut next_peer) = TestTransport::pair(id.as_str());
    registry
        .replace_bound_channel(
            &id,
            replacement,
            contract(),
            tree,
            ChannelInitialState::Cold,
        )
        .await
        .unwrap();
    let new = start(&registry, &id).await;
    assert_eq!(
        registry
            .admit_bound_ingress(&new, event(&id, "new", "new text"))
            .await,
        IngressAdmission::Accepted
    );
    let mut immediate = worker.coalesce_bound(inbox.try_recv().unwrap());
    assert_eq!(immediate.len(), 1);
    let first = immediate.pop().unwrap();
    assert_eq!(first.message.text, "old text");
    assert!(first.receipt.is_live());
    assert!(first.receipt.observation.same_registration(&old));
    assert_eq!(
        registry
            .admit_bound_ingress(&new, event(&id, "another", "more text"))
            .await,
        IngressAdmission::Accepted
    );
    let mut later = worker.coalesce_bound(inbox.try_recv().unwrap());
    assert_eq!(later.len(), 1);
    let AcceptedBoundIngress { message, receipt } = later.pop().unwrap();
    assert_eq!(message.text, "new text\nmore text");
    assert!(receipt.observation.same_registration(&new));
    assert!(old_peer.sends.try_recv().is_err());
    assert!(next_peer.sends.try_recv().is_err());
}

#[tokio::test]
async fn bound_ingress_push_and_exit_are_both_consumed() {
    let registry = Arc::new(ChannelRegistry::new());
    let tree = Arc::new(OwnershipTree::new());
    let (id, mut peer) = register(&registry, &tree, "push-exit").await;
    let (other_id, _other_peer) = register(&registry, &tree, "independent").await;
    let shutdown = CancellationToken::new();
    let task = Arc::new(router(registry.clone(), &id, DmPolicy::Pairing))
        .start_with_shutdown(shutdown.clone())
        .await
        .unwrap();
    let watched = start(&registry, &id).await;
    let unrelated = start(&registry, &other_id).await;
    peer.push.send(event(&id, "pushed-event", "hello")).unwrap();
    assert!(
        tokio::time::timeout(Duration::from_secs(2), peer.sends.recv())
            .await
            .unwrap()
            .unwrap()
            .text
            .contains("Pairing code:")
    );
    peer.exit.send(true).unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        while watched.capture.provider.state() != ProviderState::Failed {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(unrelated.capture.provider.state(), ProviderState::Ready);
    shutdown.cancel();
    task.await.unwrap();
}

use crate::gateway::agent_instance::{AgentInstance, AgentInstanceConfig, AgentRegistry};
use crate::gateway::event_emitter::{EventEmitter, RunSummary, StreamEvent};
use crate::gateway::execution_adapter::{ChatRunCancellation, ExecutionAdapter};
use crate::gateway::execution_engine::{ExecutionError, RunRequest, RunStatus};
use crate::gateway::session_manager::{SessionManager, SessionManagerConfig};

struct RunProbe {
    started: mpsc::UnboundedSender<String>,
    settled: mpsc::UnboundedSender<bool>,
}

#[async_trait::async_trait]
impl ExecutionAdapter for RunProbe {
    async fn execute(
        &self,
        _: RunRequest,
        _: Arc<AgentInstance>,
        _: Arc<dyn EventEmitter + Send + Sync>,
    ) -> Result<(), ExecutionError> {
        panic!("bound ingress must use the cancellable adapter boundary")
    }
    async fn execute_chat_run(
        &self,
        request: RunRequest,
        _: Arc<AgentInstance>,
        emitter: Arc<dyn EventEmitter + Send + Sync>,
        cancellation: ChatRunCancellation,
    ) -> Result<(), ExecutionError> {
        assert!(!cancellation.token().is_cancelled());
        self.started.send(request.input.clone()).unwrap();
        let cancelled = request.input == "hold for revocation";
        if cancelled {
            cancellation.token().cancelled().await;
        }
        // An admitted run can have an event in flight as revocation lands.
        // The real ReplyEmitter must still fence it at the transport boundary.
        emitter.emit(completion(request.run_id)).await.unwrap();
        self.settled.send(cancelled).unwrap();
        if cancelled {
            Err(ExecutionError::Cancelled)
        } else {
            Ok(())
        }
    }
    async fn cancel(&self, _: &str) -> Result<(), ExecutionError> {
        Ok(())
    }
    async fn get_status(&self, _: &str) -> Option<RunStatus> {
        None
    }
    async fn active_run_count(&self) -> usize {
        0
    }
}

fn completion(run_id: String) -> StreamEvent {
    StreamEvent::RunComplete {
        run_id,
        seq: 0,
        summary: RunSummary {
            final_response: Some("bound run result".into()),
            ..Default::default()
        },
        total_duration_ms: 0,
    }
}

async fn next<T>(receiver: &mut mpsc::UnboundedReceiver<T>) -> T {
    tokio::time::timeout(Duration::from_secs(3), receiver.recv())
        .await
        .unwrap()
        .unwrap()
}

#[tokio::test]
async fn bound_ingress_ordinary_command_and_running_cancellation_fence_successor() {
    let registry = Arc::new(ChannelRegistry::new());
    let tree = Arc::new(OwnershipTree::new());
    let (id, mut old_peer) = register(&registry, &tree, "run-and-side-effects").await;
    let scratch = tempfile::tempdir().unwrap();
    let agents = Arc::new(AgentRegistry::new());
    agents
        .register_config(
            AgentInstanceConfig {
                agent_id: "main".into(),
                workspace: scratch.path().join("workspace"),
                agent_dir: scratch.path().join("agent"),
                ..Default::default()
            },
            Arc::new(
                SessionManager::new(SessionManagerConfig {
                    db_path: scratch.path().join("sessions.db"),
                    ..Default::default()
                })
                .unwrap(),
            ),
        )
        .await;
    let (started, mut started_rx) = mpsc::unbounded_channel();
    let (settled, mut settled_rx) = mpsc::unbounded_channel();
    use crate::gateway::pairing_store::PairingStore;
    let pairing = Arc::new(SqlitePairingStore::in_memory().unwrap());
    let users = Arc::new(crate::gateway::security::store::SecurityStore::in_memory().unwrap());
    users.ensure_bootstrap_owner().unwrap();
    let mut worker = InboundMessageRouter::with_execution(
        registry.clone(),
        pairing.clone(),
        RoutingConfig::default(),
        agents,
        Arc::new(RunProbe { started, settled }),
    )
    .with_security_store(users);
    worker.register_channel_config(
        id.as_str(),
        ChannelConfig {
            dm_policy: DmPolicy::Open,
            ..Default::default()
        },
    );
    let worker = Arc::new(worker);
    let mut inbox = registry.open_bound_inbox(&worker).await;
    let old = start(&registry, &id).await;

    assert_eq!(
        registry
            .admit_bound_ingress(&old, event(&id, "command", "/voice status"))
            .await,
        IngressAdmission::Accepted
    );
    worker.dispatch_bound(inbox.try_recv().unwrap()).await;
    assert!(!next(&mut old_peer.sends).await.text.is_empty());
    assert_eq!(
        registry
            .admit_bound_ingress(&old, event(&id, "chat", "ordinary"))
            .await,
        IngressAdmission::Accepted
    );
    worker.dispatch_bound(inbox.try_recv().unwrap()).await;
    assert_eq!(next(&mut started_rx).await, "ordinary");
    assert!(!next(&mut settled_rx).await);
    assert!(next(&mut old_peer.sends)
        .await
        .text
        .contains("bound run result"));

    assert_eq!(
        registry
            .admit_bound_ingress(&old, event(&id, "stale-command", "/voice status"))
            .await,
        IngressAdmission::Accepted
    );
    assert_eq!(
        registry
            .admit_bound_ingress(&old, event(&id, "older-run", "accepted before replacement"))
            .await,
        IngressAdmission::Accepted
    );
    let (replacement, mut new_peer) = TestTransport::pair(id.as_str());
    registry
        .replace_bound_channel(
            &id,
            replacement,
            contract(),
            tree,
            ChannelInitialState::Cold,
        )
        .await
        .unwrap();
    let fresh = start(&registry, &id).await;
    worker.dispatch_bound(inbox.try_recv().unwrap()).await;
    worker.dispatch_bound(inbox.try_recv().unwrap()).await;
    assert_eq!(next(&mut started_rx).await, "accepted before replacement");
    assert!(!next(&mut settled_rx).await);
    assert!(old_peer.sends.try_recv().is_err());
    assert!(new_peer.sends.try_recv().is_err());

    let (code, _) = pairing
        .upsert(id.as_str(), "user", Default::default())
        .await
        .unwrap();
    pairing.approve(id.as_str(), &code, None).await.unwrap();
    assert_eq!(
        registry
            .admit_bound_ingress(&fresh, event(&id, "cancel", "hold for revocation"))
            .await,
        IngressAdmission::Accepted
    );
    worker.dispatch_bound(inbox.try_recv().unwrap()).await;
    assert_eq!(next(&mut started_rx).await, "hold for revocation");
    pairing.revoke(id.as_str(), "user").await.unwrap();
    assert!(next(&mut settled_rx).await);
    assert!(new_peer.sends.try_recv().is_err());
    registry.invalidate_bound_ingress(&id).await;
    assert_eq!(
        registry
            .admit_bound_ingress(&fresh, event(&id, "after-intent-revoke", "ignored"))
            .await,
        IngressAdmission::Stale
    );
}

#[tokio::test]
async fn bound_ingress_recovered_origin_keeps_core_events_without_feishu_egress() {
    use crate::gateway::event_emitter::{
        origin_fanout::OriginFanoutEmitter, CollectingEventEmitter,
    };
    let registry = Arc::new(ChannelRegistry::new());
    let (id, mut peer) =
        register(&registry, &Arc::new(OwnershipTree::new()), "restart-origin").await;
    let _ = start(&registry, &id).await;
    let base = Arc::new(CollectingEventEmitter::new());
    let emitter =
        OriginFanoutEmitter::new(base.clone(), registry, id.as_str(), "chat").with_derived_origin();
    emitter.emit(completion("recovered".into())).await.unwrap();
    assert_eq!(base.events().await.len(), 1);
    assert!(peer.sends.try_recv().is_err());
}

#[tokio::test]
async fn bound_ingress_approval_callback_keeps_original_reply_authority() {
    use crate::gateway::inbound_router::approval_callback::{
        ApprovalCallbackResult, ApprovalCallbackSink,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Default)]
    struct ApprovalProbe(AtomicUsize);
    #[async_trait::async_trait]
    impl ApprovalCallbackSink for ApprovalProbe {
        async fn handle_callback(&self, _: &str, _: &str) -> Option<ApprovalCallbackResult> {
            self.0.fetch_add(1, Ordering::Relaxed);
            Some(ApprovalCallbackResult {
                resolved: true,
                response_text: "approval recorded".into(),
            })
        }
    }

    let registry = Arc::new(ChannelRegistry::new());
    let tree = Arc::new(OwnershipTree::new());
    let (id, mut old_peer) = register(&registry, &tree, "approval-callback").await;
    let sink = Arc::new(ApprovalProbe::default());
    let worker = Arc::new(
        router(registry.clone(), &id, DmPolicy::Open).with_approval_callback_sink(sink.clone()),
    );
    let mut inbox = registry.open_bound_inbox(&worker).await;
    let old = start(&registry, &id).await;
    let prefix = crate::gateway::channel::CB_MESSAGE_ID_PREFIX;
    assert_eq!(
        registry
            .admit_bound_ingress(&old, event(&id, format!("{prefix}1"), "approve"))
            .await,
        IngressAdmission::Accepted
    );
    worker.dispatch_bound(inbox.try_recv().unwrap()).await;
    assert_eq!(next(&mut old_peer.sends).await.text, "approval recorded");

    assert_eq!(
        registry
            .admit_bound_ingress(&old, event(&id, format!("{prefix}2"), "approve"))
            .await,
        IngressAdmission::Accepted
    );
    let (replacement, mut new_peer) = TestTransport::pair(id.as_str());
    registry
        .replace_bound_channel(
            &id,
            replacement,
            contract(),
            tree,
            ChannelInitialState::Cold,
        )
        .await
        .unwrap();
    let _new = start(&registry, &id).await;
    worker.dispatch_bound(inbox.try_recv().unwrap()).await;
    assert_eq!(sink.0.load(Ordering::Relaxed), 2);
    assert!(old_peer.sends.try_recv().is_err());
    assert!(new_peer.sends.try_recv().is_err());
}

use super::super::{
    BoundDeliveryAccount, BoundDeliveryAuthority, BoundDeliveryIdentity, BoundDeliveryRoute,
};
use crate::gateway::channel_registry::{BoundSendMode, QueueDisposition, SendRetryPolicy};
use crate::gateway::delivery_queue::{
    drain_once, flush_conversation, now_secs, DeadLetterReason, DeliveryQueueConfig, DeliveryStore,
};

#[derive(Clone, Copy)]
enum OutboxTestOutcome {
    Success,
    RateLimited,
    Eof,
}

fn outbox_registry(store: &Arc<DeliveryStore>) -> Arc<ChannelRegistry> {
    Arc::new(
        ChannelRegistry::new()
            .with_delivery_store(store.clone())
            .with_send_retry_policy(SendRetryPolicy {
                max_rate_limit_retries: 0,
                ..Default::default()
            }),
    )
}

fn outbox_config() -> DeliveryQueueConfig {
    DeliveryQueueConfig {
        initial_backoff: Duration::ZERO,
        ..Default::default()
    }
}

fn outbox_contract(app: &str) -> super::super::ChannelLifecycleContract {
    let authority = BoundDeliveryAuthority::from_resolved(
        BoundDeliveryAccount {
            selected_account: "account".into(),
            region: "feishu".into(),
            app_id: app.into(),
        },
        [BoundDeliveryRoute {
            conversation: "chat".into(),
            reply_to: None,
            tenant: Some("tenant".into()),
        }],
    )
    .unwrap();
    contract().with_delivery_authority(authority)
}

async fn outbox_publish(
    registry: &Arc<ChannelRegistry>,
    outcome: OutboxTestOutcome,
) -> (ChannelId, Arc<OwnershipTree>, TestPeer, BoundObservation) {
    let tree = Arc::new(OwnershipTree::new());
    let (transport, peer) = TestTransport::pair("feishu");
    *transport.outcome.lock().unwrap() = outcome;
    let id = registry
        .register_bound_channel(
            transport,
            outbox_contract("app"),
            tree.clone(),
            ChannelInitialState::Cold,
        )
        .await
        .unwrap();
    let descriptor = registry
        .capture_bound_channel(&id)
        .await
        .unwrap()
        .descriptor;
    tree.register(
        descriptor.id,
        descriptor.owner,
        descriptor.lifetime,
        descriptor.visibility,
    )
    .unwrap();
    let observation = start(registry, &id).await;
    (id, tree, peer, observation)
}

#[tokio::test]
async fn feishu_outbox_definite_rate_limit_queues_once() {
    let store = Arc::new(DeliveryStore::open_in_memory(outbox_config()).unwrap());
    let registry = outbox_registry(&store);
    let (id, tree, mut peer, _) = outbox_publish(&registry, OutboxTestOutcome::RateLimited).await;
    let report = registry
        .send_reported(&id, OutboundMessage::text("chat", "retry me"))
        .await;
    assert_eq!(report.queue, QueueDisposition::Queued);
    assert_eq!(peer.sends.try_recv().unwrap().text, "retry me");
    assert_eq!(store.len().unwrap(), 1);

    let (replacement, mut next) = TestTransport::pair(id.as_str());
    registry
        .replace_bound_channel(
            &id,
            replacement,
            outbox_contract("app"),
            tree,
            ChannelInitialState::Cold,
        )
        .await
        .unwrap();
    start(&registry, &id).await;
    flush_conversation(&registry, &store, id.as_str(), "chat").await;
    assert_eq!(next.sends.try_recv().unwrap().text, "retry me");
    assert!(next.sends.try_recv().is_err());
    assert!(store.is_empty());
}

#[tokio::test]
async fn feishu_outbox_revalidates_identity_at_transport() {
    let store = Arc::new(DeliveryStore::open_in_memory(outbox_config()).unwrap());
    let registry = outbox_registry(&store);
    let (id, tree, mut peer, old) = outbox_publish(&registry, OutboxTestOutcome::RateLimited).await;
    assert_eq!(
        registry
            .send_reported(&id, OutboundMessage::text("chat", "old app"))
            .await
            .queue,
        QueueDisposition::Queued
    );
    assert_eq!(peer.sends.try_recv().unwrap().text, "old app");
    let rec = store.claim_due(now_secs(), 1).unwrap().remove(0);
    let (replacement, mut next) = TestTransport::pair(id.as_str());
    registry
        .replace_bound_channel(
            &id,
            replacement,
            outbox_contract("different-app"),
            tree,
            ChannelInitialState::Cold,
        )
        .await
        .unwrap();
    start(&registry, &id).await;
    assert!(registry
        .admit_bound_send(
            old,
            rec.message.clone(),
            None,
            rec.identity.as_ref(),
            Some((&store, rec.id)),
            None,
        )
        .await
        .is_err());
    flush_conversation(&registry, &store, id.as_str(), "chat").await;
    assert!(next.sends.try_recv().is_err());
    assert!(peer.sends.try_recv().is_err());
    assert_eq!(
        store.recent_dead_letters(1).unwrap()[0].reason,
        DeadLetterReason::UnprovedDestination
    );
}

#[tokio::test]
async fn feishu_outbox_settlement_failure_retains_no_queue_item() {
    let store = Arc::new(DeliveryStore::open_in_memory(outbox_config()).unwrap());
    let registry = outbox_registry(&store);
    let (id, _, mut peer, observation) =
        outbox_publish(&registry, OutboxTestOutcome::RateLimited).await;
    let report = registry
        .send_bound_reported(
            &id,
            observation.capture,
            OutboundMessage::text("chat", "settlement"),
            BoundSendMode::Settlement,
        )
        .await;
    assert_eq!(report.queue, QueueDisposition::NotQueueable);
    assert!(matches!(
        report.result,
        Err(ChannelError::RateLimited { .. })
    ));
    assert_eq!(peer.sends.try_recv().unwrap().text, "settlement");
    assert!(peer.sends.try_recv().is_err());
    assert!(store.is_empty());
    assert!(store.recent_dead_letters(1).unwrap().is_empty());
}

#[tokio::test]
async fn feishu_outbox_unknown_never_retries() {
    let store = Arc::new(DeliveryStore::open_in_memory(outbox_config()).unwrap());
    let registry = outbox_registry(&store);
    let (id, tree, mut old, _) = outbox_publish(&registry, OutboxTestOutcome::RateLimited).await;
    assert_eq!(
        registry
            .send_reported(&id, OutboundMessage::text("chat", "queued write"))
            .await
            .queue,
        QueueDisposition::Queued
    );
    assert_eq!(old.sends.try_recv().unwrap().text, "queued write");
    let (replacement, mut peer) = TestTransport::pair(id.as_str());
    *replacement.outcome.lock().unwrap() = OutboxTestOutcome::Eof;
    registry
        .replace_bound_channel(
            &id,
            replacement,
            outbox_contract("app"),
            tree,
            ChannelInitialState::Cold,
        )
        .await
        .unwrap();
    start(&registry, &id).await;
    drain_once(&registry, &store).await;
    assert_eq!(peer.sends.try_recv().unwrap().text, "queued write");
    assert_eq!(
        store.recent_dead_letters(1).unwrap()[0].reason,
        DeadLetterReason::UnknownOutcome
    );
    let report = registry
        .send_reported(&id, OutboundMessage::text("chat", "possible write"))
        .await;
    assert!(matches!(
        report.result,
        Err(ChannelError::DeliveryIndeterminate)
    ));
    assert_eq!(report.queue, QueueDisposition::NotQueueable);
    assert_eq!(peer.sends.try_recv().unwrap().text, "possible write");
    assert_eq!(
        store.recent_dead_letters(1).unwrap()[0].reason,
        DeadLetterReason::UnknownOutcome
    );
    assert_eq!(
        store.redrive_dead_letters(now_secs(), None).unwrap().moved,
        0
    );
    drain_once(&registry, &store).await;
    assert!(peer.sends.try_recv().is_err());
}

#[tokio::test]
async fn feishu_outbox_replay_requires_original_receipt_after_pairing_withdrawal() {
    use crate::gateway::pairing_store::PairingStore;

    let store = Arc::new(DeliveryStore::open_in_memory(outbox_config()).unwrap());
    let registry = outbox_registry(&store);
    let (id, _, mut peer, observation) =
        outbox_publish(&registry, OutboxTestOutcome::Success).await;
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
    approve().await;
    assert_eq!(
        registry
            .admit_bound_ingress(&observation, event(&id, "receipt", "hello"))
            .await,
        IngressAdmission::Accepted
    );
    let original = inbox.try_recv().unwrap().receipt;
    let message = OutboundMessage::text("chat", "queued receipt reply");
    let contract = outbox_contract("app");
    let authority = contract.delivery.as_ref().unwrap();
    let identity = BoundDeliveryIdentity {
        account: authority.account.clone(),
        route: authority.route(&message).unwrap().clone(),
        run_origin: Some(original.run_origin()),
    };
    let queue = || {
        store
            .enqueue_with_identity(
                id.as_str(),
                &message,
                "confirmed unsent",
                0,
                Some(&identity),
            )
            .unwrap();
    };
    queue();
    flush_conversation(&registry, &store, id.as_str(), "chat").await;
    assert_eq!(peer.sends.try_recv().unwrap().text, message.text);

    queue();
    pairing.revoke(id.as_str(), "user").await.unwrap();
    // A newly authorized observation of the same route cannot authorize the old row.
    approve().await;
    assert_eq!(
        registry
            .admit_bound_ingress(&observation, event(&id, "new receipt", "hello"))
            .await,
        IngressAdmission::Accepted
    );
    assert!(inbox.try_recv().unwrap().receipt.is_live());
    flush_conversation(&registry, &store, id.as_str(), "chat").await;
    assert!(peer.sends.try_recv().is_err());
    assert!(store.is_empty());
    let letters = store.recent_dead_letters(1).unwrap();
    assert_eq!(letters[0].reason, DeadLetterReason::UnprovedDestination);
    assert_eq!(letters[0].attempts, 0);
}

#[tokio::test]
async fn feishu_outbox_restart_cannot_restore_run_authority() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("outbox.sqlite");
    let generation = {
        let store = Arc::new(DeliveryStore::open(&path, outbox_config()).unwrap());
        let registry = outbox_registry(&store);
        let (id, _, mut peer, observation) =
            outbox_publish(&registry, OutboxTestOutcome::RateLimited).await;
        let router = Arc::new(router(registry.clone(), &id, DmPolicy::Open));
        let mut inbox = registry.open_bound_inbox(&router).await;
        assert_eq!(
            registry
                .admit_bound_ingress(&observation, event(&id, "old", "run"))
                .await,
            IngressAdmission::Accepted
        );
        let receipt = inbox.try_recv().unwrap().receipt;
        let report = registry
            .send_receipt_reported(
                &id,
                OutboundMessage::text("chat", "run reply"),
                receipt,
                BoundSendMode::Ordinary,
            )
            .await;
        assert_eq!(report.queue, QueueDisposition::Queued);
        assert_eq!(peer.sends.try_recv().unwrap().text, "run reply");
        observation.capture.provider_generation
    };
    let store = Arc::new(DeliveryStore::open(&path, outbox_config()).unwrap());
    let registry = outbox_registry(&store);
    let (id, _, mut peer, observation) =
        outbox_publish(&registry, OutboxTestOutcome::Success).await;
    let router = Arc::new(router(registry.clone(), &id, DmPolicy::Open));
    let _inbox = registry.open_bound_inbox(&router).await;
    assert_eq!(
        registry
            .admit_bound_ingress(&observation, event(&id, "new", "new run"))
            .await,
        IngressAdmission::Accepted
    );
    assert_eq!(observation.capture.provider_generation, generation);
    drain_once(&registry, &store).await;
    assert!(peer.sends.try_recv().is_err());
    assert_eq!(
        store.recent_dead_letters(1).unwrap()[0].reason,
        DeadLetterReason::UnprovedDestination
    );
}

#[tokio::test]
async fn feishu_outbox_legacy_row_retained_without_redrive() {
    use crate::gateway::channel::Attachment;
    use rusqlite::{params, Connection};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("legacy-outbox.sqlite");
    let message = OutboundMessage::text("chat", "legacy body").with_attachment(Attachment {
        id: "media".into(),
        mime_type: "image/png".into(),
        filename: None,
        size: None,
        url: None,
        path: Some("/legacy/media.png".into()),
        data: None,
        is_voice_note: false,
        is_video_note: false,
    });
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch("CREATE TABLE outbound_deliveries (
            id INTEGER PRIMARY KEY AUTOINCREMENT, channel_id TEXT NOT NULL, payload TEXT NOT NULL,
            attempts INTEGER NOT NULL DEFAULT 0, next_attempt_at INTEGER NOT NULL,
            created_at INTEGER NOT NULL, last_error TEXT);
            CREATE TABLE dead_letters (
            id INTEGER PRIMARY KEY AUTOINCREMENT, channel_id TEXT NOT NULL, payload TEXT NOT NULL,
            attempts INTEGER NOT NULL, last_error TEXT, created_at INTEGER NOT NULL, died_at INTEGER NOT NULL);").unwrap();
        let payload = serde_json::to_string(&message).unwrap();
        conn.execute(
            "INSERT INTO outbound_deliveries (channel_id, payload, next_attempt_at, created_at)
            VALUES ('feishu', ?1, ?2, ?2)",
            params![payload, now_secs()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO dead_letters (channel_id, payload, attempts, created_at, died_at)
            VALUES ('feishu', ?1, 2, ?2, ?2)",
            params![payload, now_secs()],
        )
        .unwrap();
    }
    let store = Arc::new(DeliveryStore::open(&path, outbox_config()).unwrap());
    let registry = outbox_registry(&store);
    let (_, _, mut peer, _) = outbox_publish(&registry, OutboxTestOutcome::Success).await;
    let redrive = store.redrive_dead_letters(now_secs(), None).unwrap();
    assert_eq!(redrive.moved, 0);
    assert_eq!(redrive.skipped_unsafe, 0);
    drain_once(&registry, &store).await;
    assert!(peer.sends.try_recv().is_err());
    let letters = store.recent_dead_letters(10).unwrap();
    assert_eq!(letters.len(), 2);
    for letter in letters {
        assert_eq!(letter.reason, DeadLetterReason::UnprovedDestination);
        assert_eq!(letter.message.text, "legacy body");
        assert_eq!(
            letter.message.attachments[0].path.as_deref(),
            Some("/legacy/media.png")
        );
        assert!(letter.reason.replay_safe());
        assert!(!letter.redrivable());
    }
}

fn observed_outbox_contract(app: &str, region: &str) -> super::super::ChannelLifecycleContract {
    contract().with_delivery_authority(
        BoundDeliveryAuthority::from_resolved(
            BoundDeliveryAccount {
                selected_account: "account".into(),
                region: region.into(),
                app_id: app.into(),
            },
            [],
        )
        .unwrap(),
    )
}

#[tokio::test]
async fn feishu_independent_reproof_and_revocation_at_send_entry() {
    use crate::gateway::channel::CB_MESSAGE_ID_PREFIX;
    use crate::gateway::channel_registry::BoundSendMode;
    use crate::gateway::inbound_router::approval_callback::{
        ApprovalCallbackResult, ApprovalCallbackSink,
    };
    use crate::gateway::pairing_store::PairingStore;
    use crate::gateway::security::store::{UserRole, UserStatus};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::sync::Notify;

    #[derive(Default)]
    struct DispatchProbe(AtomicUsize);

    #[async_trait::async_trait]
    impl ApprovalCallbackSink for DispatchProbe {
        async fn handle_callback(&self, _: &str, _: &str) -> Option<ApprovalCallbackResult> {
            self.0.fetch_add(1, Ordering::Relaxed);
            Some(ApprovalCallbackResult {
                resolved: true,
                response_text: "dispatched".into(),
            })
        }
    }

    async fn revoke_after_capture<T>(
        admission: impl std::future::Future<Output = T>,
        revoke: impl std::future::Future<Output = ()>,
    ) -> T {
        let captured = Arc::new(Notify::new());
        let resume = Arc::new(Notify::new());
        let (result, ()) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(
                super::super::BOUND_ROUTE_ADMISSION_BARRIER
                    .scope((captured.clone(), resume.clone()), admission),
                async {
                    captured.notified().await;
                    revoke.await;
                    resume.notify_one();
                }
            )
        })
        .await
        .expect("admission did not stop after the authorized capture");
        result
    }

    const LINKED_USER: &str = "feishu-linked-user";
    let store = Arc::new(DeliveryStore::open_in_memory(outbox_config()).unwrap());
    let registry = outbox_registry(&store);
    let tree = Arc::new(OwnershipTree::new());
    let (transport, mut first) = TestTransport::pair("feishu");
    *transport.outcome.lock().unwrap() = OutboxTestOutcome::RateLimited;
    let id = registry
        .register_bound_channel(
            transport,
            observed_outbox_contract("app", "feishu"),
            tree.clone(),
            ChannelInitialState::Cold,
        )
        .await
        .unwrap();
    let descriptor = registry
        .capture_bound_channel(&id)
        .await
        .unwrap()
        .descriptor;
    tree.register(
        descriptor.id,
        descriptor.owner,
        descriptor.lifetime,
        descriptor.visibility,
    )
    .unwrap();
    let old = start(&registry, &id).await;
    let pairing = Arc::new(SqlitePairingStore::in_memory().unwrap());
    let users = Arc::new(crate::gateway::security::store::SecurityStore::in_memory().unwrap());
    users.ensure_bootstrap_owner().unwrap();
    users
        .create_user(LINKED_USER, "Feishu member", UserRole::Member)
        .unwrap();
    let dispatch = Arc::new(DispatchProbe::default());
    let mut router =
        InboundMessageRouter::new(registry.clone(), pairing.clone(), RoutingConfig::default())
            .with_security_store(users.clone())
            .with_approval_callback_sink(dispatch.clone());
    router.register_channel_config(
        id.as_str(),
        ChannelConfig {
            dm_policy: DmPolicy::Pairing,
            ..Default::default()
        },
    );
    let router = Arc::new(router);
    let mut inbox = registry.open_bound_inbox(&router).await;
    assert_eq!(
        registry
            .admit_bound_ingress(&old, event(&id, "pairing", "hello"))
            .await,
        IngressAdmission::Accepted
    );
    assert!(matches!(
        inbox.recv().await.unwrap().receipt.route.as_ref(),
        BoundRoute::Pairing(_)
    ));
    assert!(registry
        .send_reported(&id, OutboundMessage::text("chat", "unproved"))
        .await
        .result
        .is_err());
    assert!(first.sends.try_recv().is_err());

    let (code, _) = pairing
        .upsert(id.as_str(), "user", Default::default())
        .await
        .unwrap();
    pairing
        .approve(id.as_str(), &code, Some(LINKED_USER))
        .await
        .unwrap();
    assert_eq!(
        registry
            .admit_bound_ingress(&old, event(&id, "authorized", "secret payload"))
            .await,
        IngressAdmission::Accepted
    );
    let old_receipt = inbox.recv().await.unwrap().receipt;
    assert_eq!(
        registry
            .send_reported(&id, OutboundMessage::text("chat", "queued"))
            .await
            .queue,
        QueueDisposition::Queued
    );
    assert_eq!(first.sends.try_recv().unwrap().text, "queued");
    assert!(first.sends.try_recv().is_err());
    let queued = store.claim_due(now_secs(), 1).unwrap().remove(0);
    store.clear_inflight(queued.id).unwrap();

    let (replacement, mut next) = TestTransport::pair(id.as_str());
    registry
        .replace_bound_channel(
            &id,
            replacement,
            observed_outbox_contract("app", "feishu"),
            tree.clone(),
            ChannelInitialState::Cold,
        )
        .await
        .unwrap();
    let current = start(&registry, &id).await;
    flush_conversation(&registry, &store, id.as_str(), "chat").await;
    assert_eq!(store.len().unwrap(), 1);
    assert!(next.sends.try_recv().is_err());
    assert_eq!(
        registry
            .admit_bound_ingress(&current, event(&id, "reproof", "hello again"))
            .await,
        IngressAdmission::Accepted
    );
    assert!(matches!(
        inbox.recv().await.unwrap().receipt.route.as_ref(),
        BoundRoute::Authorized(_)
    ));
    flush_conversation(&registry, &store, id.as_str(), "chat").await;
    assert_eq!(store.len().unwrap(), 0);
    assert_eq!(next.sends.try_recv().unwrap().text, "queued");
    assert!(registry
        .send_receipt_reported(
            &id,
            OutboundMessage::text("chat", "old run"),
            old_receipt,
            BoundSendMode::Ordinary
        )
        .await
        .result
        .is_err());
    assert!(registry
        .send_reported(&id, OutboundMessage::text("adjacent", "arbitrary"))
        .await
        .result
        .is_err());
    assert!(next.sends.try_recv().is_err());
    assert!(registry
        .send_reported(&id, OutboundMessage::text("chat", "new send"))
        .await
        .result
        .is_ok());
    assert_eq!(next.sends.try_recv().unwrap().text, "new send");

    let buffered = event(&id, format!("{CB_MESSAGE_ID_PREFIX}buffered"), "callback");
    assert_eq!(
        registry.admit_bound_ingress(&current, buffered).await,
        IngressAdmission::Accepted
    );
    let buffered = inbox.recv().await.unwrap();
    let direct = revoke_after_capture(
        registry.send_reported(&id, OutboundMessage::text("chat", "captured before revoke")),
        async {
            pairing.revoke(id.as_str(), "user").await.unwrap();
        },
    )
    .await;
    assert!(direct.result.is_err());
    router.dispatch_bound(buffered).await;
    assert_eq!(dispatch.0.load(Ordering::Relaxed), 0);
    assert!(next.sends.try_recv().is_err());

    let (code, _) = pairing
        .upsert(id.as_str(), "user", Default::default())
        .await
        .unwrap();
    pairing
        .approve(id.as_str(), &code, Some(LINKED_USER))
        .await
        .unwrap();
    let fresh = event(&id, format!("{CB_MESSAGE_ID_PREFIX}fresh"), "callback");
    assert_eq!(
        registry.admit_bound_ingress(&current, fresh).await,
        IngressAdmission::Accepted
    );
    // A different sender's withdrawal must leave this receipt and destination live.
    let (unrelated_code, _) = pairing
        .upsert(id.as_str(), "unrelated", Default::default())
        .await
        .unwrap();
    pairing
        .approve(id.as_str(), &unrelated_code, None)
        .await
        .unwrap();
    pairing.revoke(id.as_str(), "unrelated").await.unwrap();
    router.dispatch_bound(inbox.recv().await.unwrap()).await;
    assert_eq!(dispatch.0.load(Ordering::Relaxed), 1);
    assert_eq!(next.sends.try_recv().unwrap().text, "dispatched");
    store
        .enqueue_with_identity(
            id.as_str(),
            &queued.message,
            "confirmed unsent",
            0,
            queued.identity.as_ref(),
        )
        .unwrap();
    revoke_after_capture(
        flush_conversation(&registry, &store, id.as_str(), "chat"),
        async {
            assert_eq!(
                pairing.revoke_for_user(LINKED_USER).await.unwrap(),
                [(id.as_str().to_owned(), "user".to_owned())]
            );
        },
    )
    .await;
    assert!(next.sends.try_recv().is_err());
    assert_eq!(store.len().unwrap(), 0);
    let letters = store.recent_dead_letters(10).unwrap();
    assert_eq!(letters[0].reason, DeadLetterReason::UnprovedDestination);
    assert_eq!(letters[0].attempts, 0);

    let (code, _) = pairing
        .upsert(id.as_str(), "user", Default::default())
        .await
        .unwrap();
    pairing
        .approve(id.as_str(), &code, Some(LINKED_USER))
        .await
        .unwrap();
    let new_observation = event(&id, "active-user", "current user");
    assert_eq!(
        registry
            .admit_bound_ingress(&current, new_observation)
            .await,
        IngressAdmission::Accepted
    );
    let linked_receipt = inbox.recv().await.unwrap().receipt;
    let result = revoke_after_capture(
        registry.send_reported(&id, OutboundMessage::text("chat", "deactivated user")),
        async {
            // User status is committed before the production bulk withdrawal.
            assert_eq!(
                users
                    .update_user(LINKED_USER, None, None, Some(UserStatus::Deactivated))
                    .unwrap(),
                1
            );
        },
    )
    .await;
    assert!(result.result.is_err());
    assert!(!linked_receipt.is_live());
    assert!(next.sends.try_recv().is_err());
    users
        .update_user(LINKED_USER, None, None, Some(UserStatus::Active))
        .unwrap();
    for (app, endpoint) in [("app", "lark"), ("different-app", "feishu")] {
        store
            .enqueue_with_identity(
                id.as_str(),
                &queued.message,
                "confirmed unsent",
                0,
                queued.identity.as_ref(),
            )
            .unwrap();
        let (replacement, mut incompatible) = TestTransport::pair(id.as_str());
        registry
            .replace_bound_channel(
                &id,
                replacement,
                observed_outbox_contract(app, endpoint),
                tree.clone(),
                ChannelInitialState::Cold,
            )
            .await
            .unwrap();
        let current = start(&registry, &id).await;
        assert_eq!(
            registry
                .admit_bound_ingress(&current, event(&id, endpoint, "current account"))
                .await,
            IngressAdmission::Accepted
        );
        assert!(matches!(
            inbox.recv().await.unwrap().receipt.route.as_ref(),
            BoundRoute::Authorized(_)
        ));
        flush_conversation(&registry, &store, id.as_str(), "chat").await;
        assert_eq!(store.len().unwrap(), 0);
        assert!(incompatible.sends.try_recv().is_err());
    }
    assert_eq!(
        store
            .recent_dead_letters(10)
            .unwrap()
            .iter()
            .filter(|row| row.reason == DeadLetterReason::UnprovedDestination)
            .count(),
        3
    );

    let (replacement, mut disabled) = TestTransport::pair(id.as_str());
    registry
        .replace_bound_channel(
            &id,
            replacement,
            observed_outbox_contract("app", "feishu"),
            tree,
            ChannelInitialState::Disabled,
        )
        .await
        .unwrap();
    assert!(registry
        .send_reported(&id, OutboundMessage::text("chat", "disabled"))
        .await
        .result
        .is_err());
    assert!(disabled.sends.try_recv().is_err());
}
