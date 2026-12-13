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
        self.capture_write();
        Ok(self.sequence)
    }

    pub(super) fn advance_unreserved(&mut self) -> Option<u64> {
        // Do not spend the last revision promised to a replacement.
        let next = if self.installing && self.sequence == u64::MAX - 1 {
            Err(ChannelPublishError::Exhausted)
        } else {
            self.advance()
        };
        next.map_err(|error| Self::capture_target(Err(error))).ok()
    }

    pub(crate) fn withdraw(&mut self) -> Option<u64> {
        let next = self.advance_unreserved();
        if next.is_none() {
            self.receipt.send_replace(Receipt::Exhausted);
        }
        next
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

    pub(crate) fn capture_publication(&self) {
        if WRITES.try_with(|_| ()).is_err() {
            return;
        }
        self.channel_instance_declarations
            .lock()
            .unwrap()
            .publication
            .capture_write();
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

// Only the mutation future and its explicitly joined activation tasks contribute.
// A commit by a concurrent request must never move this request's target.
type Target = Result<Option<ChannelRevision>, ChannelPublishError>;
type Writes = Arc<std::sync::Mutex<Target>>;
tokio::task_local! { static WRITES: Writes; }

impl Publication {
    pub(super) fn capture_write(&self) {
        Self::capture_target(self.target());
    }

    fn capture_target(next: Target) {
        let _ = WRITES.try_with(|writes| {
            let mut target = writes.lock().unwrap();
            match (*target, next) {
                (Err(_), _) => (),
                (Ok(Some(previous)), Ok(Some(current))) if previous.mount != current.mount => {
                    *target = Err(ChannelPublishError::Superseded);
                }
                (_, Ok(None)) => (),
                _ => *target = next,
            }
        });
    }
}

pub(super) fn activation<F: std::future::Future>(
    future: F,
) -> impl std::future::Future<Output = F::Output> {
    let writes = WRITES.try_with(Arc::clone).ok();
    async move {
        match writes {
            Some(writes) => WRITES.scope(writes, future).await,
            None => future.await,
        }
    }
}

pub(crate) fn publication_deadline() -> Instant {
    Instant::now() + std::time::Duration::from_secs(5)
}

/// The outermost operation waits after releasing config, adapter and source guards.
pub(crate) async fn confirmed_write<T>(
    registry: Option<Arc<ChannelRegistry>>,
    operation: impl std::future::Future<Output = T>,
    succeeded: impl FnOnce(&T) -> bool,
) -> Result<T, ChannelPublishError> {
    let Some(registry) = registry else {
        return Ok(operation.await);
    };
    if WRITES.try_with(|_| ()).is_ok() {
        return Ok(operation.await);
    }
    let writes = Arc::new(std::sync::Mutex::new(registry.publication_target()));
    let result = WRITES.scope(writes.clone(), operation).await;
    if !succeeded(&result) {
        return Ok(result);
    }
    let target = (*writes.lock().unwrap())?;
    if let Some(target) = target {
        registry
            .wait_published(target, publication_deadline())
            .await?;
    }
    Ok(result)
}

pub(crate) async fn confirm_channel_rpc(
    registry: Option<Arc<ChannelRegistry>>,
    id: Option<serde_json::Value>,
    operation: impl std::future::Future<Output = crate::gateway::protocol::JsonRpcResponse>,
) -> crate::gateway::protocol::JsonRpcResponse {
    use crate::gateway::protocol::{JsonRpcResponse, SERVICE_UNAVAILABLE};
    match confirmed_write(registry, operation, JsonRpcResponse::is_success).await {
        Ok(response) => response,
        Err(error) => JsonRpcResponse::error(id, SERVICE_UNAVAILABLE, error.message()),
    }
}

impl ChannelPublishError {
    pub(crate) fn message(self) -> &'static str {
        match self {
            Self::Closed | Self::Superseded => {
                "Channel publisher closed or replaced. Saved changes remain in effect."
            }
            Self::Timeout => "Channel publication timed out. Saved changes remain in effect.",
            Self::Exhausted | Self::Failed => {
                "Channel publication failed. Saved changes remain in effect."
            }
        }
    }
}

#[cfg(test)]
mod write_tests {
    use super::*;
    use crate::gateway::handlers::channel::{handle_delete, handle_stop};
    use crate::gateway::protocol::JsonRpcRequest;
    use serde_json::json;
    use tokio::sync::RwLock;
    use tokio::time::{timeout, Duration};

    enum Finish {
        Publish,
        Fail,
        Cancel,
        Close,
    }

    fn mounted_declaration() -> (
        Arc<ChannelRegistry>,
        Arc<RwLock<crate::Config>>,
        ChannelPublisher,
    ) {
        let registry = Arc::new(ChannelRegistry::new());
        let mut config = crate::Config::default();
        config
            .channels
            .insert("held".into(), json!({"type":"telegram", "enabled": false}));
        config.save_incremental(&["channels"]).unwrap();
        registry.record_channel_instance_declarations(&config);
        let config = Arc::new(RwLock::new(config));
        let publisher = registry.mount_instances().unwrap();
        let initial = registry.publication_target().unwrap().unwrap();
        assert!(publisher.commit(initial, || Ok(())).unwrap());
        (registry, config, publisher)
    }

    #[tokio::test]
    async fn stop_waits_for_registration_captured_after_lifecycle_lock() {
        use crate::gateway::channel_registry::DesiredChannelState;
        use crate::gateway::interfaces::webhook::{WebhookChannel, WebhookChannelConfig};
        use futures::FutureExt;

        let registry = Arc::new(ChannelRegistry::new());
        let publisher = registry.mount_instances().unwrap();
        let initial = registry.publication_target().unwrap().unwrap();
        assert!(publisher.commit(initial, || Ok(())).unwrap());
        let lifecycle = registry.lifecycle_sync.lock().await;
        let mut stop = Box::pin(handle_stop(
            JsonRpcRequest::with_id("channel.stop", Some(json!({"channel_id":"late"})), json!(1)),
            registry.clone(),
        ));
        assert!(futures::poll!(&mut stop).is_pending());
        let id = registry
            .register(Box::new(WebhookChannel::new(
                "late",
                WebhookChannelConfig::default(),
            )))
            .now_or_never()
            .expect("vacant registration does not need the lifecycle lock");
        drop(lifecycle);
        let target = registry.publication_target().unwrap().unwrap();
        assert_ne!(target, initial);
        let mut changes = registry.subscribe_channel_instances();
        assert!(futures::poll!(&mut stop).is_pending());
        // The adapter runs on its own task. Wait for reservation release before
        // checking that the RPC still needs the publication acknowledgement.
        tokio::time::timeout(std::time::Duration::from_secs(2), changes.changed())
            .await
            .unwrap()
            .unwrap();
        assert!(futures::poll!(&mut stop).is_pending());
        assert_eq!(
            registry.desired_state.try_read().unwrap().get(&id),
            Some(&DesiredChannelState::Stopped)
        );
        assert!(registry.lifecycle_sync.try_lock().is_ok());
        assert!(publisher.commit(target, || Ok(())).unwrap());
        assert!(stop.await.is_success());
    }

    #[tokio::test]
    async fn concurrent_delete_waits_for_the_first_removal() {
        let _home = crate::utils::paths::IsolatedAlephHome::new();
        let (registry, config, publisher) = mounted_declaration();
        let initial = registry.publication_target().unwrap().unwrap();
        let delete = |id: u64| {
            Box::pin(handle_delete(
                JsonRpcRequest::with_id("channel.delete", Some(json!({"id":"held"})), json!(id)),
                registry.clone(),
                config.clone(),
            ))
        };
        let (mut first, mut second) = (delete(1), delete(2));
        // Queue both readers before either can take the config write lock.
        let guard = config.write().await;
        assert!(futures::poll!(&mut first).is_pending());
        assert!(futures::poll!(&mut second).is_pending());
        drop(guard);
        // Alternate the existence checks, Feishu checks and final removals.
        for _ in 0..3 {
            assert!(futures::poll!(&mut first).is_pending());
            assert!(futures::poll!(&mut second).is_pending());
        }
        assert!(!config.try_write().unwrap().channels.contains_key("held"));
        let target = registry.publication_target().unwrap().unwrap();
        assert_ne!(target, initial);
        assert!(publisher.commit(target, || Ok(())).unwrap());
        assert!(first.await.is_success());
        assert!(second.await.is_success());
    }

    // Own the publisher ourselves so deletion cannot race the worker.
    async fn held_delete(finish: Finish) {
        let _home = crate::utils::paths::IsolatedAlephHome::new();
        let (registry, config, publisher) = mounted_declaration();
        let current = || registry.publication_target().unwrap().unwrap();
        let initial = current();
        let mut change = registry.subscribe_channel_instances();
        let mut writer = Box::pin(handle_delete(
            JsonRpcRequest::with_id("channel.delete", Some(json!({"id":"held"})), json!(1)),
            registry.clone(),
            config.clone(),
        ));
        tokio::select! {
            biased;
            response = &mut writer => panic!("returned before publication: {response:?}"),
            changed = timeout(Duration::from_secs(2), change.changed()) => changed.unwrap().unwrap(),
        }
        let target = current();
        assert!(target.sequence > initial.sequence);
        assert!(!config.try_write().unwrap().channels.contains_key("held"));
        assert!(futures::poll!(&mut writer).is_pending());
        let deadline = Instant::now() + Duration::from_secs(2);
        match finish {
            Finish::Publish => {
                assert!(publisher.commit(target, || Ok(())).unwrap());
                // An unrelated later commit must not extend the original wait.
                let mut later = config.write().await;
                later
                    .channels
                    .insert("next".into(), json!({"type":"signal"}));
                registry.record_channel_instance_declarations(&later);
                drop(later);
                assert!(timeout_at(deadline, writer).await.unwrap().is_success());
            }
            Finish::Cancel => {
                drop(writer);
                assert!(publisher.commit(target, || Ok(())).unwrap());
                registry.wait_published(target, deadline).await.unwrap();
            }
            Finish::Fail | Finish::Close => {
                if matches!(finish, Finish::Close) {
                    drop(publisher);
                } else {
                    assert!(publisher
                        .commit(target, || Err("private detail".into()))
                        .is_err());
                }
                let response = timeout_at(deadline, writer).await.unwrap();
                let error = response.error.unwrap();
                assert_eq!(error.code, crate::gateway::protocol::SERVICE_UNAVAILABLE);
                assert!(!error.message.contains("private detail"));
                assert!(response.result.is_none());
                assert!(!config.read().await.channels.contains_key("held"));
            }
        }
    }

    #[tokio::test]
    async fn mounted_mutation_waits_for_publication() {
        held_delete(Finish::Publish).await;
    }
    #[tokio::test]
    async fn saved_but_unpublished_is_not_success() {
        held_delete(Finish::Fail).await;
    }
    #[tokio::test]
    async fn cancelled_writer_does_not_cancel_reconcile() {
        held_delete(Finish::Cancel).await;
    }
    #[tokio::test]
    async fn closed_mount_releases_waiting_writer() {
        held_delete(Finish::Close).await;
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
    async fn exhausted_addition_preserves_declarations_and_reserved_publication() {
        for reserved in [true, false] {
            let registry = Arc::new(ChannelRegistry::new());
            let mut config = crate::Config::default();
            config
                .channels
                .insert("kept".into(), serde_json::json!({"type":"telegram"}));
            registry.record_channel_instance_declarations(&config);
            let old = registry.channel_instance_snapshot().await;
            assert_eq!(old.len(), 1);
            registry
                .channel_instance_declarations
                .lock()
                .unwrap()
                .publication
                .sequence = if reserved { u64::MAX - 1 } else { u64::MAX };
            let publisher = registry.mount_instances().unwrap();
            let initial = registry.publication_target().unwrap().unwrap();
            if reserved {
                assert!(publisher.commit(initial, || Ok(())).unwrap());
            } else {
                assert!(publisher.commit(initial, || Err("failed".into())).is_err());
            }
            let reservation = reserved.then(|| registry.reserve_installation().unwrap());
            config
                .channels
                .insert("extra".into(), serde_json::json!({"type":"signal"}));
            let result = confirmed_write(
                Some(registry.clone()),
                async {
                    registry.record_channel_instance_declarations(&config);
                    registry.capture_publication();
                },
                |_| true,
            )
            .await;
            assert_eq!(result, Err(ChannelPublishError::Exhausted));
            assert!(!old[0].expiry.is_expired());
            assert_eq!(registry.channel_instance_snapshot().await, old);
            assert_eq!(registry.publication_target(), Ok(Some(initial)));
            if let Some(reservation) = reservation {
                assert_eq!(
                    registry
                        .channel_instance_declarations
                        .lock()
                        .unwrap()
                        .publication
                        .advance(),
                    Ok(u64::MAX)
                );
                drop(reservation);
                let last = registry.publication_target().unwrap().unwrap();
                assert!(publisher.commit(last, || Ok(())).unwrap());
                registry.wait_published(last, deadline()).await.unwrap();
            } else {
                assert_eq!(
                    registry.wait_published(initial, deadline()).await,
                    Err(ChannelPublishError::Failed)
                );
            }
        }
    }

    #[tokio::test]
    async fn exhausted_declaration_cannot_be_acknowledged_by_noop_patch() {
        use crate::config::{
            backup::ConfigBackup,
            patcher::{ConfigPatcher, PatchRequest},
        };
        let registry = Arc::new(ChannelRegistry::new());
        registry
            .channel_instance_declarations
            .lock()
            .unwrap()
            .publication
            .sequence = u64::MAX;
        let publisher = registry.mount_instances().unwrap();
        let initial = registry.publication_target().unwrap().unwrap();
        assert!(publisher.commit(initial, || Ok(())).unwrap());
        let mut config = crate::Config::default();
        let declaration =
            serde_json::json!({"type":"discord", "enabled":false, "allowed_channels":[42]});
        config.channels.insert("extra".into(), declaration.clone());
        registry.record_channel_instance_declarations(&config);
        assert!(registry.channel_instance_snapshot().await.is_empty());
        let dir = tempfile::tempdir().unwrap();
        let patcher = ConfigPatcher::new(
            Arc::new(tokio::sync::RwLock::new(config)),
            dir.path().join("config.toml"),
            ConfigBackup::new(dir.path().join("backups"), 3),
        );
        patcher.bind_capability_settings_channels(&registry);
        let result = patcher
            .apply(PatchRequest {
                path: "channels.extra".into(),
                patch: declaration,
                dry_run: false,
                health_check: false,
            })
            .await;
        assert!(result.is_err_and(|error| error.to_string().contains("Channel publication failed")));
        assert_eq!(registry.publication_target(), Ok(Some(initial)));
    }

    #[tokio::test]
    async fn exhausted_withdrawal_revokes_only_removed_declarations() {
        let registry = Arc::new(ChannelRegistry::new());
        let _publisher = registry.mount_instances().unwrap();
        let mut config = crate::Config::default();
        for id in ["kept", "removed"] {
            config
                .channels
                .insert(id.into(), serde_json::json!({"type":"telegram"}));
        }
        registry.record_channel_instance_declarations(&config);
        let old = registry.channel_instance_snapshot().await;
        registry
            .channel_instance_declarations
            .lock()
            .unwrap()
            .publication
            .sequence = u64::MAX;
        config.channels.remove("removed");
        registry.record_channel_instance_declarations(&config);
        assert_eq!(
            registry.publication_target(),
            Err(ChannelPublishError::Exhausted)
        );
        assert!(old[1].expiry.is_expired());
        assert!(!old[0].expiry.is_expired());
        assert_eq!(registry.channel_instance_snapshot().await, old[..1]);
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
