//! Acknowledgements for the currently mounted Channel instance publisher.
use tokio::sync::watch;
use tokio::time::{timeout_at, Instant};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ChannelRevision {
    pub(crate) mount: Uuid,
    pub(crate) sequence: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChannelPublishError {
    Closed,
    Superseded,
    Failed,
    Timeout,
    Exhausted,
}

#[derive(Debug, Clone, Copy, Default)]
pub(crate) enum Receipt {
    #[default]
    Boot,
    Active {
        mount: Uuid,
        applied: Option<u64>,
        failed: Option<u64>,
    },
    Closed,
    Exhausted,
}

// The sequence is protected by the same lock as declaration identities.
#[derive(Default)]
pub(crate) struct Publication {
    sequence: u64,
    installing: bool,
    receipt: watch::Sender<Receipt>,
}

impl Publication {
    pub(crate) fn target(&self) -> Result<Option<ChannelRevision>, ChannelPublishError> {
        match *self.receipt.borrow() {
            Receipt::Boot => Ok(None),
            Receipt::Active { mount, .. } => Ok(Some(ChannelRevision {
                mount,
                sequence: self.sequence,
            })),
            Receipt::Closed => Err(ChannelPublishError::Closed),
            Receipt::Exhausted => Err(ChannelPublishError::Exhausted),
        }
    }

    pub(crate) fn mount(&mut self) -> Result<ChannelRevision, ChannelPublishError> {
        match *self.receipt.borrow() {
            Receipt::Exhausted => return Err(ChannelPublishError::Exhausted),
            Receipt::Active { .. } => return Err(ChannelPublishError::Superseded),
            Receipt::Boot | Receipt::Closed => {}
        }
        let mount = Uuid::new_v4();
        self.receipt.send_replace(Receipt::Active {
            mount,
            applied: None,
            failed: None,
        });
        Ok(ChannelRevision {
            mount,
            sequence: self.sequence,
        })
    }

    pub(crate) fn advance(&mut self) -> Result<u64, ChannelPublishError> {
        self.sequence = self
            .sequence
            .checked_add(1)
            .ok_or(ChannelPublishError::Exhausted)?;
        Ok(self.sequence)
    }

    pub(crate) fn withdraw(&mut self) -> Option<u64> {
        // Withdrawals still revoke. Do not spend the last revision promised to a replacement.
        let next = if self.installing && self.sequence == u64::MAX - 1 {
            Err(ChannelPublishError::Exhausted)
        } else {
            self.advance()
        };
        next.map_err(|_| self.receipt.send_replace(Receipt::Exhausted))
            .ok()
    }

    pub(crate) fn complete(&mut self, target: ChannelRevision, success: bool) -> bool {
        if self.target() != Ok(Some(target)) {
            return false;
        }
        self.receipt.send_if_modified(|current| {
            let Receipt::Active {
                applied, failed, ..
            } = current
            else {
                return false;
            };
            if *applied == Some(target.sequence) {
                return false;
            }
            if success {
                *applied = Some(target.sequence);
                *failed = None;
            } else {
                *failed = Some(target.sequence);
            }
            true
        });
        true
    }

    pub(crate) fn close(&mut self, mount: Uuid) {
        if matches!(self.target(), Ok(Some(t)) if t.mount == mount) {
            self.receipt.send_replace(Receipt::Closed);
        }
    }

    pub(crate) fn subscribe(&self) -> watch::Receiver<Receipt> {
        self.receipt.subscribe()
    }
}

pub(crate) async fn wait(
    rx: &mut watch::Receiver<Receipt>,
    target: ChannelRevision,
    deadline: Instant,
) -> Result<(), ChannelPublishError> {
    loop {
        if Instant::now() >= deadline {
            return Err(ChannelPublishError::Timeout);
        }
        match *rx.borrow_and_update() {
            Receipt::Active {
                mount,
                applied,
                failed,
            } => {
                if mount != target.mount {
                    return Err(ChannelPublishError::Superseded);
                }
                if applied.is_some_and(|n| n >= target.sequence) {
                    return Ok(());
                }
                if failed.is_some_and(|n| n >= target.sequence) {
                    return Err(ChannelPublishError::Failed);
                }
            }
            Receipt::Exhausted => return Err(ChannelPublishError::Exhausted),
            Receipt::Boot | Receipt::Closed => return Err(ChannelPublishError::Closed),
        }
        timeout_at(deadline, rx.changed())
            .await
            .map_err(|_| ChannelPublishError::Timeout)?
            .map_err(|_| ChannelPublishError::Closed)?;
    }
}

use super::ChannelRegistry;
use std::sync::Arc;

/// Owned by the projection task, including while that task has not yet been polled.
pub(crate) struct ChannelPublisher {
    pub(crate) registry: Arc<ChannelRegistry>,
    pub(crate) mount: Uuid,
}

impl Drop for ChannelPublisher {
    fn drop(&mut self) {
        self.registry.close_publisher(self.mount);
    }
}

impl ChannelPublisher {
    /// Return false if a newer source batch superseded this snapshot.
    pub(crate) fn commit(
        &self,
        target: ChannelRevision,
        publish: impl FnOnce() -> Result<(), String>,
    ) -> Result<bool, String> {
        let mut state = self.registry.channel_instance_declarations.lock().unwrap();
        if target.mount != self.mount || state.publication.target() != Ok(Some(target)) {
            return Ok(false);
        }
        let result = publish();
        state.publication.complete(target, result.is_ok());
        result.map(|()| true)
    }
}

/// Held by the serialized source writer. Cancellation releases its reservation.
pub(super) struct Installation<'a>(&'a ChannelRegistry);
impl Drop for Installation<'_> {
    fn drop(&mut self) {
        self.0
            .channel_instance_declarations
            .lock()
            .unwrap()
            .publication
            .installing = false;
    }
}

impl ChannelRegistry {
    pub(super) fn reserve_installation(
        &self,
    ) -> Result<Installation<'_>, super::binding::ChannelBindingError> {
        let mut state = self.instance_installation()?;
        debug_assert!(!state.publication.installing);
        state.publication.installing = true;
        Ok(Installation(self))
    }

    pub(super) fn preflight_instance(&self) -> Result<(), super::binding::ChannelBindingError> {
        self.instance_installation().map(drop)
    }

    /// Serialize the last capacity check with declaration changes before claiming ownership.
    pub(super) fn instance_installation(
        &self,
    ) -> Result<
        std::sync::MutexGuard<'_, super::instances::ChannelInstanceDeclarations>,
        super::binding::ChannelBindingError,
    > {
        let state = self.channel_instance_declarations.lock().unwrap();
        if state.publication.sequence == u64::MAX {
            return Err(super::binding::ChannelBindingError::PublicationExhausted);
        }
        Ok(state)
    }

    pub(crate) fn mount_instances(
        self: &Arc<Self>,
    ) -> Result<ChannelPublisher, ChannelPublishError> {
        let target = self
            .channel_instance_declarations
            .lock()
            .unwrap()
            .publication
            .mount()?;
        Ok(ChannelPublisher {
            registry: Arc::clone(self),
            mount: target.mount,
        })
    }

    pub(crate) fn close_publisher(&self, mount: Uuid) {
        self.channel_instance_declarations
            .lock()
            .unwrap()
            .publication
            .close(mount);
    }

    pub(crate) fn publication_target(
        &self,
    ) -> Result<Option<ChannelRevision>, ChannelPublishError> {
        self.channel_instance_declarations
            .lock()
            .unwrap()
            .publication
            .target()
    }

    pub(crate) async fn wait_published(
        &self,
        target: ChannelRevision,
        deadline: Instant,
    ) -> Result<(), ChannelPublishError> {
        let mut listener = self
            .channel_instance_declarations
            .lock()
            .unwrap()
            .publication
            .subscribe();
        wait(&mut listener, target, deadline).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::time::{Duration, Instant};

    fn deadline() -> Instant {
        Instant::now() + Duration::from_secs(1)
    }

    #[tokio::test]
    async fn stale_candidate_cannot_publish_and_replay_keeps_pending_target() {
        let registry = Arc::new(ChannelRegistry::new());
        let publisher = registry.mount_instances().unwrap();
        let target = || registry.publication_target().unwrap().unwrap();
        let first = target();
        let mut config = crate::Config::default();
        config
            .channels
            .insert("test.one".into(), serde_json::json!({"type":"telegram"}));
        registry.record_channel_instance_declarations(&config);
        let second = target();
        assert_ne!(second, first);
        registry.record_channel_instance_declarations(&config);
        assert_eq!(second, target());
        assert!(!publisher.commit(first, || panic!("stale publish")).unwrap());
        assert!(publisher
            .commit(second, || Err("temporary".into()))
            .is_err());
        assert_eq!(
            registry.wait_published(second, deadline()).await,
            Err(ChannelPublishError::Failed)
        );
        assert!(publisher.commit(second, || Ok(())).unwrap());
        registry.wait_published(first, deadline()).await.unwrap();
        registry.wait_published(second, deadline()).await.unwrap();
        drop(publisher);
        assert_eq!(
            registry.wait_published(second, deadline()).await,
            Err(ChannelPublishError::Closed)
        );
    }

    #[tokio::test]
    async fn exhaustion_keeps_withdrawal_possible_for_live_entry() {
        use crate::gateway::channel::ChannelId;
        use crate::gateway::interfaces::webhook::{WebhookChannel, WebhookChannelConfig};
        let registry = Arc::new(ChannelRegistry::new());
        let _publisher = registry.mount_instances().unwrap();
        let channel = || Box::new(WebhookChannel::new("last", WebhookChannelConfig::default()));
        registry.register(channel()).await;
        let id = ChannelId::new("last");
        let old = registry.channels.read().await[&id].clone();
        registry
            .channel_instance_declarations
            .lock()
            .unwrap()
            .publication
            .sequence = u64::MAX;
        registry.register(channel()).await;
        assert!(Arc::ptr_eq(&old, &registry.channels.read().await[&id]));
        assert!(!old.instance_runtime.is_expired());
        registry.unregister(&id).await;
        assert!(old.instance_runtime.is_expired());
        assert_eq!(
            registry.publication_target(),
            Err(ChannelPublishError::Exhausted)
        );
    }

    #[tokio::test]
    async fn draining_replacement_keeps_last_revision() {
        let registry = Arc::new(ChannelRegistry::new());
        let _publisher = registry.mount_instances().unwrap();
        registry
            .channel_instance_declarations
            .lock()
            .unwrap()
            .publication
            .sequence = u64::MAX - 1;
        let reservation = registry.reserve_installation().unwrap();
        {
            let mut state = registry.channel_instance_declarations.lock().unwrap();
            assert_eq!(state.publication.withdraw(), None);
            assert_eq!(
                state.publication.target(),
                Err(ChannelPublishError::Exhausted)
            );
            assert_eq!(state.publication.advance(), Ok(u64::MAX));
        }
        drop(reservation);
        assert!(registry.reserve_installation().is_err());
    }

    #[tokio::test]
    async fn exhausted_install_cannot_claim_webhook_ownership() {
        use crate::capability::ownership::OwnershipTree;
        use crate::gateway::channel::ChannelId;
        let tree = Arc::new(OwnershipTree::new());
        let registry = Arc::new(ChannelRegistry::new().with_webhook_ownership(tree.clone()));
        registry
            .channel_instance_declarations
            .lock()
            .unwrap()
            .publication
            .sequence = u64::MAX;
        let id = ChannelId::new("unclaimed");
        assert!(registry
            .register_webhook(&id, serde_json::json!({}), false)
            .await
            .is_err());
        assert!(!registry.contains(&id).await);
        let fresh = Arc::new(ChannelRegistry::new().with_webhook_ownership(tree));
        fresh
            .register_webhook(&id, serde_json::json!({}), false)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn old_mount_cannot_ack_same_sequence() {
        let mut p = Publication::default();
        assert_eq!(p.target(), Ok(None));
        let old = p.mount().unwrap();
        let mut listener = p.subscribe();
        p.close(old.mount);
        assert_eq!(p.target(), Err(ChannelPublishError::Closed));
        let new = p.mount().unwrap();
        assert_ne!(old.mount, new.mount);
        assert_eq!(old.sequence, new.sequence);
        assert!(!p.complete(old, true));
        p.close(old.mount);
        assert_eq!(p.target(), Ok(Some(new)));
        assert_eq!(
            wait(&mut listener, old, deadline()).await,
            Err(ChannelPublishError::Superseded)
        );
        assert!(p.complete(new, true));
        assert_eq!(wait(&mut listener, new, deadline()).await, Ok(()));
    }

    #[tokio::test]
    async fn coalesced_ack_covers_prior_commit() {
        let mut p = Publication::default();
        let first = p.mount().unwrap();
        p.advance().unwrap();
        let second = p.target().unwrap().unwrap();
        assert!(!p.complete(first, true));
        assert!(p.complete(second, true));
        // A late subscriber can recover even if it missed every notification.
        let mut listener = p.subscribe();
        assert_eq!(wait(&mut listener, first, deadline()).await, Ok(()));
        assert_eq!(wait(&mut listener, second, deadline()).await, Ok(()));
        p.advance().unwrap();
        let third = p.target().unwrap().unwrap();
        assert!(p.complete(third, false));
        assert_eq!(wait(&mut listener, second, deadline()).await, Ok(()));
        assert_eq!(
            wait(&mut listener, third, deadline()).await,
            Err(ChannelPublishError::Failed)
        );
        assert!(p.complete(third, true));
        assert_eq!(wait(&mut listener, third, deadline()).await, Ok(()));
    }

    #[tokio::test(start_paused = true)]
    async fn late_ack_does_not_extend_wait() {
        let mut publication = Publication::default();
        let target = publication.mount().unwrap();
        let mut listener = publication.subscribe();
        let expired = Instant::now();
        assert!(publication.complete(target, true));
        assert_eq!(
            wait(&mut listener, target, expired).await,
            Err(ChannelPublishError::Timeout)
        );
    }

    #[tokio::test(start_paused = true)]
    async fn unacknowledged_revision_times_out_or_closes() {
        let mut p = Publication::default();
        let target = p.mount().unwrap();
        let mut rx = p.subscribe();
        assert_eq!(
            wait(&mut rx, target, deadline()).await,
            Err(ChannelPublishError::Timeout)
        );
        let waiting = wait(&mut rx, target, deadline());
        tokio::pin!(waiting);
        assert!(futures::poll!(&mut waiting).is_pending());
        p.close(target.mount);
        assert_eq!(waiting.await, Err(ChannelPublishError::Closed));
    }

    #[tokio::test]
    async fn exhaustion_keeps_withdrawal_possible() {
        let mut p = Publication::default();
        p.sequence = u64::MAX;
        let last = p.mount().unwrap();
        assert_eq!(p.advance(), Err(ChannelPublishError::Exhausted));
        assert_eq!(p.target(), Ok(Some(last)));
        p.withdraw();
        assert_eq!(p.target(), Err(ChannelPublishError::Exhausted));
        assert!(!p.complete(last, true));
        assert_eq!(
            wait(&mut p.subscribe(), last, deadline()).await,
            Err(ChannelPublishError::Exhausted)
        );
    }
}
