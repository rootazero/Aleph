use super::*;
use crate::capability::ownership::{OwnershipTree, RunId};
use crate::extension::hooks::HookExecutor;
use aleph_protocol::hook::ObserverAck;
use aleph_slot_api::hooks::HookPriority;
use aleph_slot_api::{ContractVersion, SlotId};
use std::sync::atomic::{AtomicUsize, Ordering};

struct CountedObserver {
    descriptor: HookDescriptor,
    calls: AtomicUsize,
    reply: HookResponse,
}

impl CountedObserver {
    fn new(id: &str) -> Self {
        Self {
            descriptor: HookDescriptor {
                id: id.into(),
                slot: SlotId(format!("session/{id}")),
                event: HookEventTag::Observer,
                kind: HookKind::Observer,
                priority: HookPriority::Normal,
                contract_version: ContractVersion(HOOK_CONTRACT_VERSION),
            },
            calls: AtomicUsize::new(0),
            reply: HookResponse::Observer {
                ack: ObserverAck {
                    records: Vec::new(),
                },
            },
        }
    }
}

#[async_trait::async_trait]
impl Hook for CountedObserver {
    fn descriptor(&self) -> &HookDescriptor {
        &self.descriptor
    }

    async fn execute(&self, ctx: &HookContext) -> Result<HookResponse, HookError> {
        assert_eq!(ctx.envelope.slot, self.descriptor.slot.0);
        assert!(ctx.envelope.turn_id.is_none());
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(self.reply.clone())
    }
}

#[tokio::test]
async fn session_start_discovery_and_exact_revocation_share_one_registration() {
    let registry = HookRegistry::new(HookExecutor::empty());
    let first = Arc::new(CountedObserver::new("first"));
    let other = Arc::new(CountedObserver::new("other"));
    let first_id = registry
        .register_session_start_observer(first.clone())
        .await
        .unwrap();
    let other_id = registry
        .register_session_start_observer(other.clone())
        .await
        .unwrap();
    let snapshot = registry.snapshot();
    let mut discovered = registry.discover_session_start(&snapshot);
    let stale = discovered.next().unwrap();
    let sibling = discovered.next().unwrap();
    let context = stale.context("session-1");
    let inventory = registry.runtime_inventory().await;
    assert_eq!(inventory.len(), 2);
    assert_eq!(
        inventory[0].hook_id.as_deref(),
        Some(first_id.name.as_str())
    );
    assert_eq!(
        inventory[0].source_identity.as_ref().unwrap()["revision"],
        stale.revision
    );
    assert!(inventory.iter().all(|row| row.reachable));
    registry
        .invoke_session_start(&stale, &context)
        .await
        .unwrap();

    // The ownership mutation alone must fence a request from the same revision.
    assert_eq!(
        registry.revoke_session_start_observer(&first_id),
        BoundRevoke::Revoked
    );
    assert_eq!(registry.snapshot().revision, snapshot.revision);
    assert!(registry
        .invoke_session_start(&stale, &context)
        .await
        .is_err());
    assert_eq!(first.calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        registry.revoke_session_start_observer(&first_id),
        BoundRevoke::AlreadyRevoked
    );
    assert!(registry
        .register_session_start_observer(first.clone())
        .await
        .is_err());
    registry
        .invoke_session_start(&sibling, &sibling.context("session-1"))
        .await
        .unwrap();
    assert_eq!(other.calls.load(Ordering::SeqCst), 1);
    let inventory = registry.runtime_inventory().await;
    assert!(!inventory[0].reachable);
    assert_eq!(
        inventory[1].hook_id.as_deref(),
        Some(other_id.name.as_str())
    );
    assert!(inventory[1].reachable);
    assert_eq!(registry.discover_session_start(&snapshot).count(), 1);
}

#[tokio::test]
async fn session_start_rejects_stale_revision_and_replaced_owner() {
    let tree = Arc::new(OwnershipTree::new());
    let registry = HookRegistry::new_with_ownership_tree(HookExecutor::empty(), tree.clone());
    let hook = Arc::new(CountedObserver::new("lease"));
    let id = registry
        .register_session_start_observer(hook.clone())
        .await
        .unwrap();
    let old = registry.snapshot();
    let stale = registry.discover_session_start(&old).next().unwrap();
    registry.replace_users(Vec::new()).await.unwrap();
    assert!(registry
        .invoke_session_start(&stale, &stale.context("session"))
        .await
        .is_err());
    assert_eq!(hook.calls.load(Ordering::SeqCst), 0);
    let current = registry.snapshot();
    let live = registry.discover_session_start(&current).next().unwrap();
    tree.bump(LifetimeScope::Runtime).unwrap();
    assert!(registry
        .invoke_session_start(&live, &live.context("session"))
        .await
        .is_err());
    let fresh = registry.discover_session_start(&current).next().unwrap();
    registry
        .invoke_session_start(&fresh, &fresh.context("session"))
        .await
        .unwrap();

    tree.register(
        id.clone(),
        OwnerRef::Run(RunId("replacement".into())),
        LifetimeScope::Runtime,
        VisibilityScope::default(),
    )
    .unwrap();
    assert_eq!(
        registry.revoke_session_start_observer(&id),
        BoundRevoke::NotBound
    );
    assert!(tree.resolve(&id, &VisibilityScope::default()).is_some());
    assert!(registry
        .invoke_session_start(&fresh, &fresh.context("session"))
        .await
        .is_err());
    assert_eq!(hook.calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn session_start_validates_requests_before_execute_and_accepts_only_ack() {
    let registry = HookRegistry::new(HookExecutor::empty());
    let mut unsupported = CountedObserver::new("wrong-kind");
    unsupported.descriptor.kind = HookKind::Interceptor;
    assert!(registry
        .register_session_start_observer(Arc::new(unsupported))
        .await
        .is_err());
    assert_eq!(registry.snapshot().revision, 0);

    let mut hook = CountedObserver::new("wrong-ack");
    hook.reply = HookResponse::ToolPost { replacement: None };
    let hook = Arc::new(hook);
    registry
        .register_session_start_observer(hook.clone())
        .await
        .unwrap();
    let snapshot = registry.snapshot();
    let discovered = registry.discover_session_start(&snapshot).next().unwrap();
    let mut context = discovered.context("session");
    context.envelope.slot = "other-slot".into();
    assert!(registry
        .invoke_session_start(&discovered, &context)
        .await
        .is_err());
    context = discovered.context("session");
    context.envelope.turn_id = Some("turn".into());
    assert!(registry
        .invoke_session_start(&discovered, &context)
        .await
        .is_err());
    assert_eq!(hook.calls.load(Ordering::SeqCst), 0);

    let error = registry
        .invoke_session_start(&discovered, &discovered.context("session"))
        .await
        .unwrap_err();
    assert!(error.message.contains("response"), "{error}");
    assert_eq!(hook.calls.load(Ordering::SeqCst), 1);
}
